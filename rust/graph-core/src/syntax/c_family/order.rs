//! Preserve Go sort.Slice tie order: typedefs, named tags and declarations can
//! share both start line and name. Their relative order affects compound IDs,
//! lexical containers and the emitted record stream. Partition lightweight
//! indices rather than repeatedly moving the much larger entities.
//!
//! The partitioning and pivot rules follow Go's sort/zsortfunc.go.
// Copyright 2009 The Go Authors.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
use super::Entity;

fn pivot(xs: &[usize], less: &impl Fn(usize, usize) -> bool) -> (usize, usize) {
    let mut flips = 0;
    let mut median = |mut positions: [usize; 3]| {
        for (i, j) in [(0, 1), (1, 2), (0, 1)] {
            if less(xs[positions[j]], xs[positions[i]]) {
                positions.swap(i, j);
                flips += 1;
            }
        }
        positions[1]
    };
    let q = xs.len() / 4;
    let mut points = [q, q * 2, q * 3];
    if xs.len() >= 50 {
        for p in &mut points {
            *p = median([*p - 1, *p, *p + 1]);
        }
    }
    (median(points), flips)
}

fn mostly_sorted(xs: &mut [usize], less: &impl Fn(usize, usize) -> bool) -> bool {
    let mut i = 1;
    for _ in 0..5 {
        while i < xs.len() && !less(xs[i], xs[i - 1]) {
            i += 1;
        }
        if i == xs.len() {
            return true;
        }
        if xs.len() < 50 {
            return false;
        }
        xs.swap(i - 1, i);
        for j in (1..i).rev() {
            if !less(xs[j], xs[j - 1]) {
                break;
            }
            xs.swap(j - 1, j);
        }
        for j in i + 1..xs.len() {
            if !less(xs[j], xs[j - 1]) {
                break;
            }
            xs.swap(j - 1, j);
        }
    }
    false
}
fn heap(xs: &mut [usize], less: &impl Fn(usize, usize) -> bool) {
    let down = |xs: &mut [usize], mut i: usize| {
        while 2 * i + 1 < xs.len() {
            let mut j = 2 * i + 1;
            if j + 1 < xs.len() && less(xs[j], xs[j + 1]) {
                j += 1
            }
            if !less(xs[i], xs[j]) {
                break;
            }
            xs.swap(i, j);
            i = j;
        }
    };
    for root in (0..xs.len() / 2).rev() {
        down(xs, root)
    }
    for end in (1..xs.len()).rev() {
        xs.swap(0, end);
        down(&mut xs[..end], 0)
    }
}
fn order(
    mut xs: &mut [usize],
    mut before: Option<usize>,
    mut limit: u32,
    less: &impl Fn(usize, usize) -> bool,
) {
    let (mut balanced, mut partitioned) = (true, true);
    while xs.len() > 12 {
        let n = xs.len();
        if limit == 0 {
            return heap(xs, less);
        }
        if !balanced {
            let mut rand = n as u64;
            let mid = n / 4 * 2;
            for k in mid - 1..=mid + 1 {
                rand ^= rand << 13;
                rand ^= rand >> 7;
                rand ^= rand << 17;
                let pos = rand as usize & ((n + 1).next_power_of_two() - 1);
                xs.swap(k, pos % n);
            }
            limit -= 1;
        }
        let (mut p, flips) = pivot(xs, less);
        if flips == 12 {
            xs.reverse();
            p = n - p - 1;
        }
        if balanced && partitioned && (flips == 0 || flips == 12) && mostly_sorted(xs, less) {
            return;
        }
        let v = xs[p];
        let equal = before.is_some_and(|x| !less(x, v));
        xs.swap(0, p);
        let mut unchanged = true;
        let left = |x| if equal { !less(v, x) } else { less(x, v) };
        let (mut i, mut j) = (1, n - 1);
        loop {
            while i <= j && left(xs[i]) {
                i += 1;
            }
            while i <= j && !left(xs[j]) {
                j -= 1;
            }
            if i > j {
                break;
            }
            unchanged = false;
            xs.swap(i, j);
            i += 1;
            j -= 1;
        }
        if equal {
            before = Some(xs[i - 1]);
            xs = &mut xs[i..];
            continue;
        }
        partitioned = unchanged;
        xs.swap(0, j);
        balanced = j.min(n - j) >= n / 8;
        let (a, b) = xs.split_at_mut(j);
        let b = &mut b[1..];
        if j < n - j {
            order(a, before, limit, less);
            before = Some(v);
            xs = b;
        } else {
            order(b, Some(v), limit, less);
            xs = a;
        }
    }
    for i in 1..xs.len() {
        for j in (1..=i).rev() {
            if !less(xs[j], xs[j - 1]) {
                break;
            }
            xs.swap(j, j - 1);
        }
    }
}
pub(super) fn sort(items: &mut [Entity]) {
    let n = items.len();
    let mut xs = (0..n).collect::<Vec<_>>();
    let key = |i: usize| (items[i].relation_start(), items[i].name.as_str());
    order(&mut xs, None, usize::BITS - n.leading_zeros(), &|a, b| {
        key(a) < key(b)
    });
    for first in 0..n {
        let mut at = first;
        while xs[at] != first {
            let next = xs[at];
            items.swap(at, next);
            xs[at] = at;
            at = next;
        }
        xs[at] = at;
    }
}
