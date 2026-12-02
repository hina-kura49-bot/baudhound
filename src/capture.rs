//! In-memory representation of a logic capture.
//!
//! Every channel is stored as its initial level plus the sample indices at
//! which it toggles. UART analysis only ever needs edge timing, so this keeps
//! memory proportional to activity instead of capture length.

/// One digital channel of a capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    /// Display name (for example `D0` or `Channel 3`).
    pub name: String,
    /// Level of the very first sample.
    pub initial: bool,
    /// Sample indices at which the level toggles; the new level starts at
    /// that index. Strictly increasing.
    pub edges: Vec<u64>,
}

impl Channel {
    /// Creates a channel from an initial level and toggle positions.
    pub fn new(name: impl Into<String>, initial: bool, edges: Vec<u64>) -> Self {
        Self {
            name: name.into(),
            initial,
            edges,
        }
    }

    /// Creates a channel that never toggles.
    pub fn constant(name: impl Into<String>, level: bool) -> Self {
        Self::new(name, level, Vec::new())
    }

    /// Builds a channel from one level per sample.
    pub fn from_levels<I: IntoIterator<Item = bool>>(name: impl Into<String>, levels: I) -> Self {
        let mut b = EdgeBuilder::default();
        for (i, l) in levels.into_iter().enumerate() {
            b.push(i as u64, l);
        }
        b.finish(name)
    }

    /// Level of sample `t`.
    pub fn level_at(&self, t: u64) -> bool {
        let n = self.edges.partition_point(|&e| e <= t);
        self.initial ^ (n % 2 == 1)
    }

    /// Level held right after edge number `i`.
    pub fn level_after(&self, i: usize) -> bool {
        self.initial ^ i.is_multiple_of(2)
    }

    /// Level after the last edge.
    pub fn final_level(&self) -> bool {
        self.initial ^ (self.edges.len() % 2 == 1)
    }

    /// Complete pulses between consecutive edges as `(level, width)`.
    /// The partial runs before the first and after the last edge are skipped.
    pub fn pulses(&self) -> impl Iterator<Item = (bool, u64)> + '_ {
        self.edges
            .windows(2)
            .enumerate()
            .map(|(i, w)| (self.level_after(i), w[1] - w[0]))
    }

    /// Level of the longest run, counting the partial runs at both ends of a
    /// capture that is `len` samples long. This is the best guess for the
    /// idle level of a serial line.
    pub fn dominant_level(&self, len: u64) -> bool {
        let Some(&first) = self.edges.first() else {
            return self.initial;
        };
        let last = *self.edges.last().unwrap_or(&first);
        let mut best = (first, self.initial);
        let tail = len.saturating_sub(last);
        if tail > best.0 {
            best = (tail, self.final_level());
        }
        for (level, w) in self.pulses() {
            if w > best.0 {
                best = (w, level);
            }
        }
        best.1
    }
}

/// Incrementally turns `(sample index, level)` observations into edges.
#[derive(Debug, Default, Clone)]
pub struct EdgeBuilder {
    initial: Option<bool>,
    last: bool,
    edges: Vec<u64>,
}

impl EdgeBuilder {
    /// Records the level observed at sample `idx`. Indices must be
    /// non-decreasing. Two toggles at the same index cancel out.
    pub fn push(&mut self, idx: u64, level: bool) {
        match self.initial {
            None => {
                self.initial = Some(level);
                self.last = level;
            }
            Some(_) if level != self.last => {
                if self.edges.last() == Some(&idx) {
                    self.edges.pop();
                } else {
                    self.edges.push(idx);
                }
                self.last = level;
            }
            Some(_) => {}
        }
    }

    /// Finishes the channel.
    pub fn finish(self, name: impl Into<String>) -> Channel {
        let initial = self.initial.unwrap_or(false);
        // A cancelled first toggle can leave an edge at index 0; fold it into
        // the initial level so that `edges` only holds real transitions.
        let mut ch = Channel::new(name, initial, self.edges);
        if ch.edges.first() == Some(&0) {
            ch.edges.remove(0);
            ch.initial = !ch.initial;
        }
        ch
    }
}

/// A multi-channel capture with a fixed time base.
#[derive(Debug, Clone)]
pub struct Capture {
    /// Ticks per second. For sample-based formats this is the sample rate.
    pub samplerate: f64,
    /// Length of the capture in ticks.
    pub num_samples: u64,
    /// Channels in file order.
    pub channels: Vec<Channel>,
}

impl Capture {
    /// Capture length in seconds.
    pub fn duration(&self) -> f64 {
        if self.samplerate > 0.0 {
            self.num_samples as f64 / self.samplerate
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_levels_records_toggles() {
        let ch = Channel::from_levels("D0", [true, true, false, false, true]);
        assert!(ch.initial);
        assert_eq!(ch.edges, vec![2, 4]);
        assert!(ch.level_at(0));
        assert!(ch.level_at(1));
        assert!(!ch.level_at(2));
        assert!(!ch.level_at(3));
        assert!(ch.level_at(4));
        assert!(ch.level_at(100));
        assert!(ch.final_level());
    }

    #[test]
    fn same_index_toggles_cancel() {
        let mut b = EdgeBuilder::default();
        b.push(0, true);
        b.push(5, false);
        b.push(5, true);
        b.push(9, false);
        let ch = b.finish("x");
        assert_eq!(ch.edges, vec![9]);
    }

    #[test]
    fn pulses_and_dominant_level() {
        let ch = Channel::new("x", true, vec![100, 110, 130, 140]);
        let p: Vec<_> = ch.pulses().collect();
        assert_eq!(p, vec![(false, 10), (true, 20), (false, 10)]);
        assert!(ch.dominant_level(1000));
        let low = Channel::new("y", false, vec![5, 6]);
        assert!(!low.dominant_level(1000));
    }

    #[test]
    fn constant_channel_level() {
        let ch = Channel::constant("c", true);
        assert!(ch.level_at(12345));
        assert!(ch.dominant_level(10));
        assert_eq!(ch.pulses().count(), 0);
    }
}
