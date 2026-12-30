//! Classify the entire input before dispatch. The provider and standalone
//! reader already supply sibling-aware verdicts and decoded source views.
//! Workers have exclusive ownership of file slots. A slow first file cannot
//! hold up dispatch or reserve all the retry slots.
use crate::{
    apply_declarations,
    model::{Diagnostic, File, Inventory},
    process_guarded, retryable_timeout, RETRY_ALONE_LIMIT,
};
use std::sync::Mutex;

#[derive(Default)]
struct Outcome {
    native: bool,
    warnings: Vec<Diagnostic>,
    timeout: Option<Box<(crate::Parsed, Option<crate::fallback::components::View>)>>,
}

struct Extraction<'a> {
    key: &'a str,
    full: bool,
    syntax_only: bool,
    sites: bool,
}

impl Extraction<'_> {
    fn run(
        &self,
        file: &mut File,
        defer_timeout: bool,
        package: Option<&mut Option<crate::syntax::Tree>>,
    ) -> Outcome {
        if file.cached {
            // Declaration rows and file facts were validated on input.
            // A component still needs its source mask for the full relink.
            if let Some((_, backend)) = crate::syntax::families::lookup(&file.language) {
                backend.restore_view(file, self.syntax_only);
            }
            return Outcome::default();
        }
        let mut tree = None;
        // Unselected producers in a mixed request retain the same
        // declarations but leave secondary projections to the adapter.
        let backend = crate::syntax::families::lookup(&file.language).map(|(_, b)| b);
        let keep = super::selected(&file.language).then_some(&mut tree);
        let parsed = match backend {
            Some(backend) => {
                backend.declarations(file, self.full || package.is_some(), self.sites, keep)
            }
            None => (crate::fallback::parse_file(file), None),
        };
        if defer_timeout && retryable_timeout(&parsed.0) {
            return Outcome {
                timeout: Some(Box::new(parsed)),
                ..Outcome::default()
            };
        }
        let project = !self.syntax_only && parsed.0.failures.is_empty();
        let warnings = apply_declarations(self.key, self.syntax_only, file, parsed);
        if let (Some(backend), Some(tree)) = (backend, tree.filter(|_| project)) {
            if let Some(slot) = package {
                *slot = Some(tree);
            } else {
                backend.project(file, &tree, self.sites);
            }
        }
        Outcome {
            native: false,
            warnings,
            timeout: None,
        }
    }

    // These trees never cross worker boundaries. A timeout, recovery or
    // unavailable sibling sends the whole package to ordinary linking.
    fn go_package(&self, group: Vec<Job<'_>>, defer_timeout: bool) {
        let count = group.len();
        let mut trees = Vec::with_capacity(count);
        for (file, outcome) in group {
            let mut retained = None;
            if !outcome.native {
                *outcome = process_guarded(file, |file| {
                    self.run(file, defer_timeout, Some(&mut retained))
                });
            }
            trees.push((file, retained, outcome.native));
        }
        // Cached files already own valid declarations and facts. Only request
        // their trees when the ordinary package resolver would need them,
        // and only after all fresh siblings produced a usable tree.
        let routes = trees
            .iter()
            .any(|(f, _, _)| !f.call_exclusions.excludes_go_routes());
        if routes
            && trees
                .iter()
                .all(|(f, t, native)| !f.skip && (*native || f.cached || t.is_some()))
        {
            for (file, tree, native) in &mut trees {
                // An active sibling may need this file's syntax for route
                // projection, even when its declarations came from Metal.
                if file.cached || *native {
                    *tree = crate::syntax::registrations::cached_go_tree(file);
                    if tree.is_none() {
                        break;
                    }
                }
            }
        }
        // A package with no routes can project all remaining siblings
        // independently. Keep native files in the package for active routes.
        let count = if routes {
            count
        } else {
            trees.iter().filter(|(_, _, native)| !native).count()
        };
        #[cfg(metal_gpu)]
        for (file, tree, native) in &mut trees {
            if *native && tree.is_none() {
                process_guarded(file, |f| super::gpu::frontend::go::finish(f, self.full));
            }
        }
        let mut trees: Vec<_> = trees
            .into_iter()
            .filter_map(|(f, t, _)| Some((f, t?)))
            .collect();
        if count > 0 && trees.len() == count {
            trees.sort_unstable_by(|a, b| a.0.path.cmp(&b.0.path));
            crate::syntax::registrations::project_go_package(trees, self.full, self.sites);
        } else if self.full {
            for (file, tree) in trees {
                if file.cached {
                    continue;
                }
                process_guarded(file, |file| {
                    if let Some((_, backend)) = crate::syntax::families::lookup(&file.language) {
                        backend.project(file, &tree, self.sites);
                    }
                });
            }
        }
    }

    fn dispatch<'a>(
        &self,
        workers: usize,
        large: Vec<Batch<'a>>,
        ordinary: impl Iterator<Item = Batch<'a>> + Send,
    ) {
        let queue = Mutex::new(ordinary);
        let run = |batch: Batch<'a>| match batch {
            Batch::Single((file, result)) => {
                if !result.native {
                    *result = process_guarded(file, |file| self.run(file, workers > 1, None));
                } else if !self.syntax_only && file.language == "Go" {
                    #[cfg(metal_gpu)]
                    process_guarded(file, |f| super::gpu::frontend::go::finish(f, self.full));
                }
            }
            Batch::Go(group) => self.go_package(group, workers > 1),
        };
        let drain = || loop {
            let job = queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .next();
            let Some(job) = job else { break };
            run(job);
        };
        std::thread::scope(|scope| {
            // Give one worker the largest parses up front. Others never
            // wait for those parses, and this worker can rejoin the queue.
            scope.spawn(|| {
                large.into_iter().for_each(run);
                drain();
            });
            for _ in 1..workers {
                scope.spawn(drain);
            }
        });
    }
}

type Job<'a> = (&'a mut File, &'a mut Outcome);

enum Batch<'a> {
    Single(Job<'a>),
    Go(Vec<Job<'a>>),
}
impl Batch<'_> {
    fn bytes(&self) -> usize {
        match self {
            Batch::Single((file, _)) => file.content.len(),
            Batch::Go(group) => group.iter().map(|(file, _)| file.content.len()).sum(),
        }
    }
}

// Move jobs, never the inventory or its result slots. Restored trees are
// usually cheap, except for Go siblings that can require a package reparse.
// A separate worker runs large jobs serially to avoid stacking tree peaks.
fn schedule(batches: Vec<Batch<'_>>) -> (Vec<Batch<'_>>, Vec<Batch<'_>>) {
    // Ordinary medium-sized jobs can run together. Reserve the large lane
    // only when a single job already consumes half the parser allowance.
    let separate = batches
        .iter()
        .any(|batch| batch.bytes() >= crate::inventory::LIMIT / 2);
    let (mut large, mut ordinary): (Vec<_>, Vec<_>) = batches
        .into_iter()
        .partition(|batch| separate && batch.bytes() >= crate::inventory::LIMIT / 8);
    let cost = |batch: &Batch<'_>| {
        std::cmp::Reverse(match batch {
            Batch::Single((file, _)) if file.cached => 0,
            _ => batch.bytes(),
        })
    };
    ordinary.sort_by_key(cost);
    large.sort_by_key(cost);
    (large, ordinary)
}

// Retain at most a single file limit of source per package worker. A
// larger group falls back to individual declaration and route passes.
fn packages<'a>(jobs: impl Iterator<Item = Job<'a>>) -> Vec<Batch<'a>> {
    let mut groups = std::collections::HashMap::new();
    let mut batches = Vec::new();
    for job in jobs {
        if job.0.language != "Go" {
            batches.push(Batch::Single(job));
            continue;
        }
        let (dir, package) = crate::syntax::registrations::go_package_key(job.0);
        let index = *groups
            .entry((dir.to_owned(), package.to_owned()))
            .or_insert_with(|| {
                batches.push(Batch::Go(Vec::new()));
                batches.len() - 1
            });
        if let Batch::Go(group) = &mut batches[index] {
            group.push(job);
        }
    }
    let mut ready = Vec::with_capacity(batches.len());
    for batch in batches {
        match batch {
            Batch::Go(group)
                if group.iter().map(|(f, _)| f.content.len()).sum::<usize>()
                    > crate::inventory::LIMIT =>
            {
                ready.extend(group.into_iter().map(Batch::Single))
            }
            _ => ready.push(batch),
        }
    }
    ready
}

fn extract(inv: &mut Inventory, syntax_only: bool, sites: bool) {
    let extraction = Extraction {
        key: &inv.key,
        full: inv.full,
        syntax_only,
        sites,
    };
    let mut outcomes: Vec<_> = (0..inv.files.len()).map(|_| Outcome::default()).collect();
    #[cfg(metal_gpu)]
    if !sites && crate::syntax::default_budget(inv.scope_timeout.as_ref()) {
        super::gpu::frontend::prepare(&mut inv.files, inv.full, |i, file, parsed| {
            outcomes[i].warnings =
                apply_declarations(extraction.key, syntax_only, file, (parsed, None));
            outcomes[i].native = true;
        });
    }
    let jobs = inv
        .files
        .iter_mut()
        .zip(&mut outcomes)
        .filter(|(file, result)| !file.skip && (!result.native || file.language == "Go"));
    let group = !syntax_only
        && super::selected("Go")
        && crate::syntax::default_budget(inv.scope_timeout.as_ref());
    if inv.workers > 1 && crate::syntax::default_budget(inv.scope_timeout.as_ref()) {
        let batches = if group {
            packages(jobs)
        } else {
            jobs.map(Batch::Single).collect()
        };
        let (large, ordinary) = schedule(batches);
        extraction.dispatch(inv.workers, large, ordinary.into_iter());
    } else if group {
        extraction.dispatch(inv.workers, Vec::new(), packages(jobs).into_iter());
    } else {
        extraction.dispatch(inv.workers, Vec::new(), jobs.map(Batch::Single));
    }
    let mut retries = 0;
    for (file, result) in inv.files.iter_mut().zip(outcomes) {
        if let Some(initial) = result.timeout {
            let warnings = process_guarded(file, |file| {
                if retries < RETRY_ALONE_LIMIT {
                    retries += 1;
                    drop(initial);
                    extraction.run(file, false, None).warnings
                } else {
                    apply_declarations(extraction.key, syntax_only, file, *initial)
                }
            });
            inv.warnings.extend(warnings);
        } else {
            inv.warnings.extend(result.warnings);
        }
        inv.failures.append(&mut file.failures);
    }
    crate::syntax::c_family::qualify_included_types(inv);
    inv.failures.sort_by(|a, b| a.file_path.cmp(&b.file_path));
}

pub(crate) fn populate(
    inv: &mut Inventory,
    workers: usize,
    syntax_only: bool,
    sites: bool,
    read: impl FnOnce(&mut dyn FnMut(File)) -> std::io::Result<()>,
) -> std::io::Result<()> {
    read(&mut |file| inv.files.push(file))?;
    prepare(inv, workers, syntax_only, sites);
    Ok(())
}

pub(crate) fn prepare(inv: &mut Inventory, workers: usize, syntax_only: bool, sites: bool) {
    inv.workers = worker_limit(workers.clamp(1, inv.files.len().max(1)));
    #[cfg(metal_gpu)]
    let accelerator = if syntax_only {
        None
    } else {
        super::gpu::extract::Context::begin(&inv.files)
    };
    extract(inv, syntax_only, sites);
    #[cfg(metal_gpu)]
    if let Some(accelerator) = accelerator {
        accelerator.prepare(&mut inv.files);
    }
    inv.workers = worker_limit(inv.workers.min(8));
}

// Re-sample after classification and again after extraction. The OS probe
// accounts for the live source, both engines' facts, the host and other
// jobs. Never increase the worker reservation supplied by the host.
fn worker_limit(requested: usize) -> usize {
    extern "C" {
        fn graph_available_bytes() -> u64;
    }
    // SAFETY: the probe takes no arguments and returns a scalar count.
    crate::standalone_workers(requested, unsafe { graph_available_bytes() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_jobs_start_first_without_reordering_inventory() {
        let sizes = [2, 123, 50, crate::inventory::LIMIT / 2, 30];
        let mut files = sizes.map(|n| File {
            content: vec![0; n],
            ..Default::default()
        });
        files[1].cached = true;
        let mut outcomes = sizes.map(|_| Outcome::default());
        let (large, ordinary) = schedule(
            files
                .iter_mut()
                .zip(&mut outcomes)
                .map(Batch::Single)
                .collect(),
        );
        assert_eq!(large.len(), 1);
        assert_eq!(
            ordinary.iter().map(Batch::bytes).collect::<Vec<_>>(),
            [50, 30, 2, 123]
        );
        assert_eq!(files.map(|f| f.content.len()), sizes);
    }

    #[test]
    fn package_workers_require_complete_bounded_siblings() {
        let go = |path: &str, package: &str| File {
            path: path.into(),
            language: "Go".into(),
            content: format!("package {package}\n").into_bytes(),
            ..File::default()
        };
        let mut files = [
            go("a.go", "app"),
            go("b.go", "app"),
            go("b_test.go", "app_test"),
            go("sub/a.go", "app"),
            go("sub/b.go", "app"),
            go("large/a.go", "app"),
            go("large/b.go", "app"),
            File {
                language: "Rust".into(),
                ..File::default()
            },
        ];
        files[3].cached = true;
        files[5].content.resize(crate::inventory::LIMIT, b' ');
        let mut results = (0..files.len())
            .map(|_| Outcome::default())
            .collect::<Vec<_>>();
        let batches = packages(files.iter_mut().zip(&mut results));
        assert_eq!(batches.len(), 6);
        let groups: Vec<_> = batches
            .iter()
            .filter_map(|batch| match batch {
                Batch::Go(jobs) => Some(jobs.iter().map(|j| j.0.path.as_str()).collect::<Vec<_>>()),
                _ => None,
            })
            .collect();
        assert_eq!(
            groups,
            [
                vec!["a.go", "b.go"],
                vec!["b_test.go"],
                vec!["sub/a.go", "sub/b.go"]
            ]
        );
    }
}
