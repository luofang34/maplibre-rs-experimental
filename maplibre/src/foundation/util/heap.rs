//! Sizes of the heap storage tile data holds.

/// Bytes the vector has allocated, filled or not.
pub(crate) fn vec_bytes<T>(values: &Vec<T>) -> usize {
    values.capacity().saturating_mul(size_of::<T>())
}
