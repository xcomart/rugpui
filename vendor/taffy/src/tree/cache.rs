//! A cache for storing the results of layout computation

#![allow(clippy::unusual_byte_groupings)]

use crate::geometry::Size;
use crate::style::AvailableSpace;
// RULOGMAN PATCH: exact measure cache (the imports)
use crate::geometry::Line;
use crate::tree::{LayoutInput, LayoutOutput, RunMode, SizingMode};
use crate::util::sys::Vec;
use crate::RequestedAxis;

// RULOGMAN PATCH: exact measure cache. Upstream keeps nine measurements a node
// in slots picked from `known_dimensions` and `available_space`, while a lookup
// also compares `parent_size`. A flex container asks its children the same
// question twice, before and after it knows its own size, and the two differ in
// `parent_size` alone: each answer evicted the other, and every level of nested
// columns doubled the work below it (DioxusLabs/taffy#1148, fixed differently
// in 0.14). Here an answer is kept under everything it depends on, whole, so a
// hit is what computing it again would return.
/// The most measurements kept for each node in the tree. A node in a deep form
/// is asked about two dozen different questions; the bound is for a tree that
/// keeps asking new ones.
const MAX_MEASURE_ENTRIES: usize = 64;

// Manually written-out results of float to u32 bit casts because
// `f32::to_bits` is not yet const at our MSRV.

/// `f32::INFINITY` as a u32
const INFINITY_BITS: u32 = 0b_0_11111111_00000000000000000000000_u32;
/// `f32::NEG_INFINITY` as a u32
const NEG_INFINITY_BITS: u32 = 0b_1_11111111_00000000000000000000000_u32;

// The `CacheKey` encodes two f32s as a u64. We know that the f32s will always be
// non-negative, so we pack two extra bits encoding the `RequestedAxis` into the
// sign bits of the f32s. These constants help to encode and decode those bits.

/// The sign bit of the first f32
const SIGN_BIT_1: u64 = 1u64 << 63;
/// The sign bit of the second f32
const SIGN_BIT_2: u64 = 1u64 << 31;
/// Mask of both sign bits (used to compute NON_SIGN_BITS_MASK)
const BOTH_SIGN_BITS_MASK: u64 = SIGN_BIT_1 | SIGN_BIT_2;
/// Mask of excluding the sign bits (used when setting/getting the size excluding the packed bits)
const NON_SIGN_BITS_MASK: u64 = !BOTH_SIGN_BITS_MASK;

/// Pack `Option<f32>` into `u32`
#[inline(always)]
fn option_cache_key(input: Option<f32>) -> u32 {
    match input {
        Some(value) => value.to_bits(),
        None => INFINITY_BITS,
    }
}

/// Pack `Size<Option<f32>>` into `u64`
#[inline(always)]
fn size_option_cache_key(input: Size<Option<f32>>) -> u64 {
    (option_cache_key(input.width) as u64) << 32 | option_cache_key(input.height) as u64
}

/// Pack `AvailableSpace` into `u32`
#[inline(always)]
fn available_space_cache_key(input: AvailableSpace) -> u32 {
    match input {
        AvailableSpace::Definite(value) => (-value).to_bits(),
        AvailableSpace::MinContent => NEG_INFINITY_BITS,
        AvailableSpace::MaxContent => INFINITY_BITS,
    }
}

/// Pack `Size<AvailableSpace>` into `u64`
#[inline(always)]
#[allow(dead_code)]
fn size_available_space_cache_key(input: Size<AvailableSpace>) -> u64 {
    (available_space_cache_key(input.width) as u64) << 32 | available_space_cache_key(input.height) as u64
}

/// Encodes combination of a `known_dimension` (Option<f32>) and `AvailableSpace` in
/// a single dimension into a cache key in a single dimension.
#[inline(always)]
fn mixed_cache_key(kd: Option<f32>, avs: AvailableSpace) -> u32 {
    kd.map(|kd| kd.to_bits()).unwrap_or_else(|| available_space_cache_key(avs))
}

/// Encodes combination of a `known_dimension` (Option<f32>) and `AvailableSpace` in
/// two dimensions into a cache key in a single dimension.
#[inline(always)]
fn size_mixed_cache_key(kd: Size<Option<f32>>, avs: Size<AvailableSpace>) -> u64 {
    (mixed_cache_key(kd.width, avs.width) as u64) << 32 | mixed_cache_key(kd.height, avs.height) as u64
}

/// Space-optimised cache key that packs bits into as small a size as possible
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize))]
struct CacheKey {
    /// The initial cached size of the node itself
    kd_available_space: u64,
    /// The initial cached size of the parent's node
    parent_size: u64,
}

impl CacheKey {
    #[inline(always)]
    /// Return the parent size with the extra bits that encode the requested axis masked out
    fn parent_size(&self) -> u64 {
        self.parent_size & NON_SIGN_BITS_MASK
    }

    // RULOGMAN PATCH: exact measure cache
    /// Return the bits that encode the requested axis
    #[inline(always)]
    fn axis_bits(&self) -> u64 {
        self.parent_size & BOTH_SIGN_BITS_MASK
    }
}

impl From<&LayoutInput> for CacheKey {
    fn from(input: &LayoutInput) -> Self {
        // Pack axis enum into spare bits in the known_dimensions and available_space values
        let extra_bits = match input.axis {
            RequestedAxis::Horizontal => SIGN_BIT_1,
            RequestedAxis::Vertical => SIGN_BIT_2,
            RequestedAxis::Both => SIGN_BIT_1 | SIGN_BIT_2,
        };

        Self {
            kd_available_space: size_mixed_cache_key(input.known_dimensions, input.available_space),
            parent_size: (size_option_cache_key(input.parent_size) & NON_SIGN_BITS_MASK) | extra_bits,
        }
    }
}

/// Cached intermediate layout results
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub(crate) struct CacheEntry<T> {
    /// The key for the cache entry
    key: CacheKey,
    /// The cached size and baselines of the item
    content: T,
}

// RULOGMAN PATCH: exact measure cache
/// A measurement of a node, and all the inputs it was computed from
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize))]
struct MeasureEntry {
    /// The sizes the node was measured under, and the axis asked for
    key: CacheKey,
    /// Whether the node's own size styles applied
    sizing_mode: SizingMode,
    /// Which of the node's vertical margins could collapse with its parent's
    vertical_margins_are_collapsible: Line<bool>,
    /// The result, with the margins a block parent collapses
    output: LayoutOutput,
}

impl MeasureEntry {
    /// Whether this is the answer to `input`, whose key is `key`. One computed
    /// for both axes answers for either; one computed for a single axis may hold
    /// anything in the other.
    #[inline(always)]
    fn answers(&self, key: &CacheKey, input: &LayoutInput) -> bool {
        self.key.kd_available_space == key.kd_available_space
            && self.key.parent_size() == key.parent_size()
            && self.key.axis_bits() & key.axis_bits() == key.axis_bits()
            && self.sizing_mode == input.sizing_mode
            && self.vertical_margins_are_collapsible == input.vertical_margins_are_collapsible
    }
}

/// A cache for caching the results of a sizing a Grid Item or Flexbox Item
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Cache {
    /// The cache entry for the node's final layout
    final_layout_entry: Option<CacheEntry<LayoutOutput>>,
    // RULOGMAN PATCH: exact measure cache
    /// The node's preliminary size measurements
    measure_entries: Vec<MeasureEntry>,
    /// The measurement to replace next, once there are `MAX_MEASURE_ENTRIES`
    next_measure_entry: usize,
    /// Tracks if all cache entries are empty
    is_empty: bool,
}

impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}

impl Cache {
    /// Create a new empty cache
    pub const fn new() -> Self {
        // RULOGMAN PATCH: exact measure cache
        Self { final_layout_entry: None, measure_entries: Vec::new(), next_measure_entry: 0, is_empty: true }
    }

    /// Try to retrieve a cached result from the cache
    #[inline]
    pub fn get(&self, input: &LayoutInput) -> Option<LayoutOutput> {
        let key = CacheKey::from(input);
        match input.run_mode {
            RunMode::PerformLayout => self.final_layout_entry.filter(|entry| entry.key == key).map(|e| e.content),
            // RULOGMAN PATCH: exact measure cache
            RunMode::ComputeSize => {
                self.measure_entries.iter().find(|entry| entry.answers(&key, input)).map(|entry| entry.output)
            }
            RunMode::PerformHiddenLayout => None,
        }
    }

    /// Store a computed size in the cache
    pub fn store(&mut self, input: &LayoutInput, layout_output: LayoutOutput) {
        let key = CacheKey::from(input);
        match input.run_mode {
            RunMode::PerformLayout => {
                self.is_empty = false;
                self.final_layout_entry = Some(CacheEntry { key, content: layout_output })
            }
            RunMode::ComputeSize => {
                self.is_empty = false;
                // RULOGMAN PATCH: exact measure cache
                let entry = MeasureEntry {
                    key,
                    sizing_mode: input.sizing_mode,
                    vertical_margins_are_collapsible: input.vertical_margins_are_collapsible,
                    output: layout_output,
                };
                if self.measure_entries.len() < MAX_MEASURE_ENTRIES {
                    self.measure_entries.push(entry);
                } else {
                    self.measure_entries[self.next_measure_entry] = entry;
                    self.next_measure_entry = (self.next_measure_entry + 1) % MAX_MEASURE_ENTRIES;
                }
            }
            RunMode::PerformHiddenLayout => {}
        }
    }

    /// Clear all cache entries and reports clear operation outcome ([`ClearState`])
    pub fn clear(&mut self) -> ClearState {
        if self.is_empty {
            return ClearState::AlreadyEmpty;
        }
        self.is_empty = true;
        self.final_layout_entry = None;
        // RULOGMAN PATCH: exact measure cache
        self.measure_entries.clear();
        self.next_measure_entry = 0;
        ClearState::Cleared
    }

    /// Returns true if all cache entries are None, else false
    pub fn is_empty(&self) -> bool {
        // RULOGMAN PATCH: exact measure cache
        self.final_layout_entry.is_none() && self.measure_entries.is_empty()
    }
}

/// Clear operation outcome. See [`Cache::clear`]
pub enum ClearState {
    /// Cleared some values
    Cleared,
    /// Everything was already cleared
    AlreadyEmpty,
}
