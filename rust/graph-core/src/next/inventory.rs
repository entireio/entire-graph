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
    fn run(&self, file: &mut File, defer_timeout: bool) -> Outcome {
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
            Some(backend) => backend.declarations(file, self.full, self.sites, keep),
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
            backend.project(file, &tree, self.sites);
        }
        Outcome {
            warnings,
            timeout: None,
        }
    }

    fn dispatch<'a>(
        &self,
        workers: usize,
        large: Vec<Job<'a>>,
        ordinary: impl Iterator<Item = Job<'a>> + Send,
    ) {
        let queue = Mutex::new(ordinary);
        let run = |(file, result): Job<'a>| {
            *result = process_guarded(file, |file| self.run(file, workers > 1));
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

fn extract(inv: &mut Inventory, syntax_only: bool, sites: bool) {
    let extraction = Extraction {
        key: &inv.key,
        full: inv.full,
        syntax_only,
        sites,
    };
    let mut outcomes: Vec<_> = (0..inv.files.len()).map(|_| Outcome::default()).collect();
    // Only change scheduling when two decoded inputs together exceed
    // the parser limit and each is larger than half that limit.
    let competing = inv.workers > 1
        && inv
            .files
            .iter()
            .filter(|f| !f.skip && f.content.len() > crate::inventory::LIMIT / 2)
            .nth(1)
            .is_some();
    let jobs = inv
        .files
        .iter_mut()
        .zip(&mut outcomes)
        .filter(|(file, _)| !file.skip);
    if competing {
        // Smaller generated tables and large source files can still add
        // substantial trees alongside the largest parse. Group them too.
        // Move only references so timeout retries retain inventory order.
        let (mut large, ordinary): (Vec<_>, Vec<_>) =
            jobs.partition(|(file, _)| file.content.len() >= crate::inventory::LIMIT / 8);
        large.sort_by_key(|(file, _)| std::cmp::Reverse(file.content.len()));
        extraction.dispatch(inv.workers, large, ordinary.into_iter());
    } else {
        extraction.dispatch(inv.workers, Vec::new(), jobs);
    }
    let mut retries = 0;
    for (file, result) in inv.files.iter_mut().zip(outcomes) {
        if let Some(initial) = result.timeout {
            let warnings = process_guarded(file, |file| {
                if retries < RETRY_ALONE_LIMIT {
                    retries += 1;
                    drop(initial);
                    extraction.run(file, false).warnings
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
    extract(inv, syntax_only, sites);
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
