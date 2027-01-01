//! File-local work runs against immutable project indexes. A producer can
//! retain one mutable state per file across passes, but only the caller
//! publishes rows. Each worker has its own bounded stream so a later file
//! cannot fill the earlier file's queue.

use crate::model::Relation;
use std::{sync::mpsc, thread};

pub(super) fn resolve<T: Send>(
    states: &mut [T],
    workers: usize,
    emit: &mut dyn FnMut(Relation),
    run: impl Fn(usize, &mut T, &mut dyn FnMut(Relation)) + Sync,
) {
    with_owner(states, workers, emit, |_| false, &run, &run);
}

// A stateful pass can pin a subset of files to the caller. Those files
// visit its cache in their original order. The caller also takes a regular
// share of unpinned files instead of blocking on its workers for every row.
pub(super) fn with_owner<T: Send>(
    states: &mut [T],
    workers: usize,
    emit: &mut dyn FnMut(Relation),
    pinned: impl Fn(usize) -> bool,
    mut local: impl FnMut(usize, &mut T, &mut dyn FnMut(Relation)),
    run: impl Fn(usize, &mut T, &mut dyn FnMut(Relation)) + Sync,
) {
    let workers = workers.min(states.len());
    if workers < 2 {
        for (i, state) in states.iter_mut().enumerate() {
            local(i, state, emit);
        }
        return;
    }
    enum Slot<'a, T> {
        Owner(&'a mut T),
        Worker(usize),
    }
    let mut stripes: Vec<Vec<_>> = (1..workers).map(|_| Vec::new()).collect();
    let mut order = Vec::with_capacity(states.len());
    let mut next = 0;
    for (i, state) in states.iter_mut().enumerate() {
        if pinned(i) {
            order.push(Slot::Owner(state));
            continue;
        }
        if next == 0 {
            order.push(Slot::Owner(state));
        } else {
            stripes[next - 1].push((i, state));
            order.push(Slot::Worker(next - 1));
        }
        next = (next + 1) % workers;
    }
    thread::scope(|scope| {
        let mut queues = Vec::new();
        let run = &run;
        for stripe in stripes {
            if stripe.is_empty() {
                // Unpinned ordinals fill the stripes in order.
                break;
            }
            let (tx, rx) = mpsc::sync_channel(32);
            queues.push(rx);
            scope.spawn(move || {
                for (i, state) in stripe {
                    run(i, state, &mut |row| {
                        let _ = tx.send(Some(row));
                    });
                    // Even a file with no output occupies one slot.
                    if tx.send(None).is_err() {
                        break;
                    }
                }
            });
        }
        for (i, slot) in order.into_iter().enumerate() {
            match slot {
                Slot::Owner(state) => local(i, state, emit),
                Slot::Worker(worker) => {
                    while let Ok(Some(row)) = queues[worker].recv() {
                        emit(row);
                    }
                }
            }
        }
    });
}

// The whole table is needed by later passes. Allocate only the result
// slots and assign each one to a single writer.
pub(super) fn collect<T: Send + Default>(
    count: usize,
    workers: usize,
    build: impl Fn(usize) -> T + Sync,
) -> Vec<T> {
    let mut result: Vec<_> = (0..count).map(|_| T::default()).collect();
    let workers = workers.min(count).max(1);
    if workers == 1 {
        for (i, slot) in result.iter_mut().enumerate() {
            *slot = build(i);
        }
        return result;
    }
    thread::scope(|scope| {
        let build = &build;
        let size = count.div_ceil(workers);
        let mut chunks = result.chunks_mut(size).enumerate();
        let fill = move |(chunk, slots): (usize, &mut [T])| {
            for (offset, slot) in slots.iter_mut().enumerate() {
                *slot = build(chunk * size + offset);
            }
        };
        let Some(first) = chunks.next() else {
            return;
        };
        for chunk in chunks {
            scope.spawn(move || fill(chunk));
        }
        fill(first);
    });
    result
}
