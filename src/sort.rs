//! Exact, byte-bounded external frequency counting.
//!
//! Runs contain (group, key length, weight, full key). Successive runs in a
//! tier are compacted together so neither input size nor cardinality sets the
//! number of active merge readers.

#[cfg(test)]
thread_local! { pub(crate) static PROFILE_SORTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
use crate::model::{MAX_CELL, MAX_COLS, MAX_ROW};
use crate::resource::{check_cancel, Scratch, ScratchFile};
use anyhow::{ensure, Context, Result};
use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::io::{BufRead, BufReader, BufWriter, Seek, Write};
use std::mem;

const ARENA_BYTES: usize = 32 * 1024 * 1024;
const INDEX_BYTES: usize = 16 * 1024 * 1024;
const FAN_IN: usize = 16;
// Sparse cleaned rows include a column and length per cell, plus an ordinal.
const ROW_KEY_BYTES: usize = MAX_ROW + MAX_COLS * 8 + 16;
const IO_BUFFER_BYTES: usize = 128 * 1024;
const HEADER_BYTES: usize = 16;
// Up to 65 KiB of indices into the current run. Separate columns' slots so
// a stream of identifiers does not evict the neighboring low-cardinality fields.
const CACHE_GROUPS: usize = 256;
const CACHE_KEYS: usize = 64;

#[derive(Clone, Copy)]
struct Entry {
    group: u32,
    start: u32,
    len: u32,
    weight: u32,
}

impl Entry {
    fn key<'a>(&self, arena: &'a [u8]) -> &'a [u8] {
        let start = self.start as usize;
        &arena[start..start + self.len as usize]
    }
}

fn sort_entries(arena: &[u8], entries: &mut [Entry]) {
    entries.sort_unstable_by(|left, right| {
        left.group
            .cmp(&right.group)
            .then_with(|| left.key(arena).cmp(right.key(arena)))
    });
}

fn emit_entries(
    arena: &[u8],
    entries: &[Entry],
    mut visit: impl FnMut(u32, &[u8], u64) -> Result<()>,
) -> Result<()> {
    let mut pending: Option<(u32, &[u8], u64)> = None;
    for entry in entries {
        let key = entry.key(arena);
        match &mut pending {
            Some((group, prior_key, count)) if entry.group == *group && key == *prior_key => {
                *count = count
                    .checked_add(u64::from(entry.weight))
                    .context("frequency count overflow")?;
            }
            _ => {
                if let Some((group, value, count)) = pending {
                    visit(group, value, count)?;
                }
                pending = Some((entry.group, key, u64::from(entry.weight)));
            }
        }
    }
    if let Some((group, value, count)) = pending {
        visit(group, value, count)?;
    }
    Ok(())
}

fn write_record(mut writer: impl Write, group: u32, key: &[u8], count: u64) -> Result<()> {
    let mut header = [0; HEADER_BYTES];
    header[..4].copy_from_slice(&group.to_le_bytes());
    header[4..8].copy_from_slice(&u32::try_from(key.len())?.to_le_bytes());
    header[8..].copy_from_slice(&count.to_le_bytes());
    writer.write_all(&header)?;
    writer.write_all(key)?;
    Ok(())
}

// The source is the final tie-breaker, so a heap pop has deterministic order
// even when every input run has the same current key.
struct Head {
    group: u32,
    key: Vec<u8>,
    source: usize,
    count: u64,
}

impl Ord for Head {
    fn cmp(&self, other: &Self) -> Ordering {
        self.group
            .cmp(&other.group)
            .then_with(|| self.key.cmp(&other.key))
            .then_with(|| self.source.cmp(&other.source))
    }
}
impl PartialOrd for Head {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Head {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Head {}

fn read_record(reader: &mut impl BufRead, head: &mut Head, key_limit: usize) -> Result<bool> {
    if reader.fill_buf()?.is_empty() {
        return Ok(false);
    }
    let mut header = [0; HEADER_BYTES];
    reader
        .read_exact(&mut header)
        .context("truncated frequency run header")?;
    head.group = u32::from_le_bytes(header[..4].try_into()?);
    let key_len = u32::from_le_bytes(header[4..8].try_into()?) as usize;
    head.count = u64::from_le_bytes(header[8..].try_into()?);
    ensure!(
        key_len <= key_limit && head.count > 0,
        "invalid frequency run record"
    );
    reserve_bounded(&mut head.key, key_len, key_limit)?;
    head.key.resize(key_len, 0);
    reader
        .read_exact(&mut head.key)
        .context("truncated frequency run key")?;
    Ok(true)
}

fn merge<F>(runs: &[ScratchFile], key_limit: usize, mut visit: F) -> Result<()>
where
    F: FnMut(u32, &[u8], u64) -> Result<()>,
{
    let mut readers = Vec::with_capacity(runs.len());
    let mut heap = BinaryHeap::with_capacity(runs.len());
    for (source, run) in runs.iter().enumerate() {
        let mut input = run.reopen()?;
        input.rewind()?;
        let mut reader = BufReader::with_capacity(IO_BUFFER_BYTES, input);
        let mut head = Head {
            source,
            group: 0,
            key: Vec::new(),
            count: 0,
        };
        if read_record(&mut reader, &mut head, key_limit)? {
            heap.push(Reverse(head));
        }
        readers.push(reader);
    }
    let mut previous_group = 0;
    let mut previous_key = Vec::new();
    let mut weight = 0u64;
    let mut processed_bytes = 0;
    while let Some(Reverse(mut head)) = heap.pop() {
        processed_bytes += HEADER_BYTES + head.key.len();
        if processed_bytes >= 4 << 20 {
            check_cancel()?;
            processed_bytes = 0;
        }
        if weight == 0 || head.group != previous_group || head.key != previous_key {
            if weight != 0 {
                visit(previous_group, &previous_key, weight)?;
            }
            previous_group = head.group;
            mem::swap(&mut head.key, &mut previous_key);
            weight = head.count;
        } else {
            weight = weight
                .checked_add(head.count)
                .context("frequency count overflow")?;
        }
        if read_record(&mut readers[head.source], &mut head, key_limit)? {
            heap.push(Reverse(head));
        }
    }
    if weight != 0 {
        visit(previous_group, &previous_key, weight)?;
    }
    Ok(())
}

fn write_run(
    scratch: &Scratch,
    fill: impl FnOnce(&mut BufWriter<&mut ScratchFile>) -> Result<()>,
) -> Result<ScratchFile> {
    let mut run = scratch.create()?;
    {
        let mut writer = BufWriter::with_capacity(IO_BUFFER_BYTES, &mut run);
        fill(&mut writer)?;
        writer.flush()?;
    }
    Ok(run)
}

fn compact(scratch: &Scratch, runs: &[ScratchFile], key_limit: usize) -> Result<ScratchFile> {
    write_run(scratch, |writer| {
        merge(runs, key_limit, |group, key, weight| {
            write_record(&mut *writer, group, key, weight)
        })
    })
}

// Vec::push/extend can otherwise grow capacity past a configured limit by
// doubling. Only grow when necessary, respecting the aggregate allocation cap.
fn reserve_bounded<T>(items: &mut Vec<T>, needed: usize, limit: usize) -> Result<()> {
    if needed > items.capacity() {
        let target = items
            .capacity()
            .saturating_mul(2)
            .max(1024)
            .max(needed)
            .min(limit);
        items.try_reserve_exact(target - items.len())?;
    }
    Ok(())
}

pub(crate) struct Sorter {
    scratch: Scratch,
    arena: Vec<u8>,
    entries: Vec<Entry>,
    recent: Vec<u32>,
    last: Box<[u32; CACHE_GROUPS]>,
    hash: RandomState,
    tiers: Vec<Vec<ScratchFile>>,
    arena_limit: usize,
    entry_limit: usize,
    fan_in: usize,
    row_keys: bool,
}

impl Sorter {
    pub(crate) fn new(scratch: &Scratch) -> Result<Self> {
        Ok(Self {
            scratch: scratch.clone(),
            arena: Vec::new(),
            entries: Vec::new(),
            recent: Vec::new(),
            last: Box::new([u32::MAX; CACHE_GROUPS]),
            hash: RandomState::new(),
            tiers: Vec::new(),
            arena_limit: ARENA_BYTES,
            entry_limit: INDEX_BYTES / mem::size_of::<Entry>(),
            fan_in: FAN_IN,
            row_keys: false,
        })
    }

    /// Clean exports sort complete rows. Limit simultaneous large merge keys
    /// to four input heads and one pending key, independent of row count.
    #[cfg(any(windows, test))]
    pub(crate) fn for_rows(scratch: &Scratch) -> Result<Self> {
        Ok(Self {
            fan_in: 4,
            row_keys: true,
            ..Self::new(scratch)?
        })
    }

    fn key_limit(&self) -> usize {
        if self.row_keys {
            ROW_KEY_BYTES
        } else {
            MAX_CELL
        }
    }

    fn increment(&mut self, index: u32, group: u32, key: &[u8]) -> bool {
        if let Some(entry) = self.entries.get_mut(index as usize) {
            if entry.group == group && entry.weight < u32::MAX && entry.key(&self.arena) == key {
                entry.weight += 1;
                return true;
            }
        }
        false
    }

    pub(crate) fn push(&mut self, group: u32, key: &[u8]) -> Result<()> {
        ensure!(
            key.len() <= self.key_limit() && key.len() <= self.arena_limit,
            "sort key exceeds the supported size"
        );
        let column = group as usize % CACHE_GROUPS;
        // The ordinal makes row keys unique, so hashing them cannot find a hit.
        let slot = if self.row_keys {
            None
        } else {
            if self.increment(self.last[column], group, key) {
                return Ok(());
            }
            let slot = column * CACHE_KEYS + (self.hash.hash_one(key) as usize % CACHE_KEYS);
            if let Some(&index) = self.recent.get(slot) {
                if self.increment(index, group, key) {
                    self.last[column] = index;
                    return Ok(());
                }
            }
            Some(slot)
        };
        if key.len() > self.arena_limit - self.arena.len() || self.entries.len() == self.entry_limit
        {
            self.flush_entries()?;
        }
        let start = self.arena.len();
        reserve_bounded(&mut self.arena, start + key.len(), self.arena_limit)?;
        let entry_count = self.entries.len() + 1;
        reserve_bounded(&mut self.entries, entry_count, self.entry_limit)?;
        self.arena.extend_from_slice(key);
        if let Some(slot) = slot {
            if slot >= self.recent.len() {
                self.recent.resize(slot + 1, u32::MAX);
            }
            self.last[column] = self.entries.len() as u32;
            self.recent[slot] = self.last[column];
        }
        self.entries.push(Entry {
            group,
            start: start as u32,
            len: key.len() as u32,
            weight: 1,
        });
        Ok(())
    }

    fn spill_run(&mut self) -> Result<ScratchFile> {
        debug_assert!(!self.entries.is_empty());
        sort_entries(&self.arena, &mut self.entries);
        let run = write_run(&self.scratch, |writer| {
            emit_entries(&self.arena, &self.entries, |group, key, count| {
                write_record(&mut *writer, group, key, count)
            })
        })?;
        self.arena.clear();
        self.entries.clear();
        self.recent.clear();
        self.last.fill(u32::MAX);
        Ok(run)
    }

    fn flush_entries(&mut self) -> Result<()> {
        let mut run = self.spill_run()?;
        let mut level = 0;
        loop {
            if self.tiers.len() == level {
                self.tiers.push(Vec::with_capacity(self.fan_in));
            }
            self.tiers[level].push(run);
            if self.tiers[level].len() < self.fan_in {
                return Ok(());
            }
            run = compact(&self.scratch, &self.tiers[level], self.key_limit())?;
            self.tiers[level].clear();
            level += 1;
        }
    }

    pub(crate) fn finish(mut self, visit: impl FnMut(u32, &[u8], u64) -> Result<()>) -> Result<()> {
        check_cancel()?;
        // Small input can be handled without creating any frequency scratch files.
        if self.tiers.is_empty() {
            sort_entries(&self.arena, &mut self.entries);
            return emit_entries(&self.arena, &self.entries, visit);
        }
        // The last batch goes directly to the final merge. Filling a tier
        // here would rewrite an entire run set just to read it back once.
        let last = self.spill_run()?;
        let key_limit = self.key_limit();
        drop(self.arena);
        drop(self.entries);
        let mut runs: VecDeque<_> = self.tiers.into_iter().flatten().collect();
        runs.push_front(last);
        while runs.len() > self.fan_in {
            // Compact the shorter runs first and minimize the number rewritten
            // when only a few excess runs remain.
            let arity = 2 + (runs.len() - 2) % (self.fan_in - 1);
            let inputs: Vec<_> = runs.drain(..arity).collect();
            runs.push_back(compact(&self.scratch, &inputs, key_limit)?);
        }
        merge(runs.make_contiguous(), key_limit, visit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::io::Cursor;

    #[test]
    fn merging_many_tiny_runs_is_exact_and_sorted() -> Result<()> {
        let scratch = Scratch::new(None, 16 * 1024 * 1024)?;
        let mut sorter = Sorter::new(&scratch)?;
        sorter.arena_limit = 60;
        sorter.entry_limit = 5;
        sorter.fan_in = 3;
        let mut oracle = BTreeMap::new();
        for i in 0..1000u32 {
            let group = (i * 19) % 11;
            let mut key = format!("key{}", i % 17).into_bytes();
            if i % 5 == 0 {
                key.push(0);
            }
            sorter.push(group, &key)?;
            *oracle.entry((group, key)).or_insert(0u64) += 1;
        }
        sorter.push(3, b"")?;
        oracle.insert((3, Vec::new()), 1);
        let mut got = Vec::new();
        sorter.finish(|group, key, count| {
            got.push(((group, key.to_vec()), count));
            Ok(())
        })?;
        assert_eq!(got, oracle.into_iter().collect::<Vec<_>>());
        Ok(())
    }

    #[test]
    fn final_merge_uses_no_intermediate_copy_at_fan_in() -> Result<()> {
        for count in [FAN_IN - 1, FAN_IN, FAN_IN + 1] {
            let run_bytes = (HEADER_BYTES + 1) as u64;
            let budget = if count <= FAN_IN { count } else { 2 * FAN_IN };
            let scratch = Scratch::new(None, budget as u64 * run_bytes)?;
            let mut sorter = Sorter::new(&scratch)?;
            sorter.entry_limit = 1;
            for i in (0..count).rev() {
                sorter.push(0, &[i as u8])?;
            }
            let mut next = 0;
            sorter.finish(|group, key, weight| {
                assert_eq!((group, key, weight), (0, [next as u8].as_slice(), 1));
                next += 1;
                Ok(())
            })?;
            assert_eq!(next, count);
            if count <= FAN_IN {
                assert_eq!(scratch.peak(), count as u64 * run_bytes);
            }
        }
        Ok(())
    }

    #[test]
    fn row_keys_support_wide_binary_records_across_merge_tiers() -> Result<()> {
        let scratch = Scratch::new(None, 64 << 20)?;
        let mut sorter = Sorter::for_rows(&scratch)?;
        assert_eq!(sorter.fan_in, 4);
        sorter.entry_limit = 1;
        let mut key = vec![0; ROW_KEY_BYTES + 1];
        assert!(sorter.push(0, &key).is_err());
        assert!(Sorter::new(&scratch)?
            .push(0, &key[..MAX_CELL + 1])
            .is_err());
        key.pop();
        key[0] = 1;
        sorter.push(0, &key)?;
        for i in [4u8, 0, 3, 2] {
            sorter.push(0, &[i])?;
        }
        let mut next = 0;
        sorter.finish(|group, bytes, count| {
            assert_eq!((group, bytes[0], count), (0, next, 1));
            if next == 1 {
                assert_eq!(bytes, key);
            } else {
                assert_eq!(bytes.len(), 1);
            }
            next += 1;
            Ok(())
        })?;
        assert_eq!(next, 5);
        Ok(())
    }

    #[test]
    fn interleaved_repeats_use_one_weighted_entry_per_column() -> Result<()> {
        let scratch = Scratch::new(None, 1)?;
        let mut sorter = Sorter::new(&scratch)?;
        sorter.entry_limit = 5;
        for _ in 0..10_000 {
            for group in 0..5 {
                sorter.push(group, &[group as u8])?;
            }
        }
        assert_eq!(sorter.entries.len(), 5);
        let mut n = 0;
        sorter.finish(|group, key, weight| {
            assert_eq!((group, key, weight), (n, [n as u8].as_slice(), 10_000));
            n += 1;
            Ok(())
        })?;
        assert_eq!(n, 5);
        Ok(())
    }

    #[test]
    fn empty_and_unspilled_inputs_use_no_disk_budget() -> Result<()> {
        let scratch = Scratch::new(None, 1)?;
        Sorter::new(&scratch)?.finish(|_, _, _| unreachable!())?;
        let mut sorter = Sorter::new(&scratch)?;
        for _ in 0..8 {
            sorter.push(42, b"x")?;
        }
        let mut count = 0;
        sorter.finish(|g, k, n| {
            assert_eq!((g, k), (42, b"x".as_slice()));
            count += n;
            Ok(())
        })?;
        assert_eq!(count, 8);
        Ok(())
    }

    #[test]
    fn truncated_run_cannot_silently_lose_records() {
        let mut input = Vec::new();
        write_record(&mut input, 42, b"abc", 9).unwrap();
        input.pop();
        let mut head = Head {
            group: 0,
            key: vec![],
            source: 0,
            count: 0,
        };
        assert!(read_record(&mut Cursor::new(input), &mut head, MAX_CELL).is_err());
    }
}
