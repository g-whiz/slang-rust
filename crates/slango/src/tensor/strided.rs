use std::ops::{Bound, Range};
use std::rc::Rc;

use crate::error::{Error, ErrorKind, Result};

/// What an error of [`Strided::whole`] says that the crate could not do.
const CREATE: &str = "create a tensor";
/// What an error of a new view of a tensor says that the crate could not do.
pub(super) const VIEW: &str = "create a view of a tensor";
/// What an error of a write to a tensor says that the crate could not do.
pub(super) const WRITE: &str = "write a tensor";

/// Returns the indexes that `bounds` name in a dimension of the size `size`,
/// which can lie outside the dimension.
pub(super) fn range_within(size: usize, bounds: (Bound<usize>, Bound<usize>)) -> Range<usize> {
    let start = match bounds.0 {
        Bound::Included(start) => start,
        Bound::Excluded(before) => before.saturating_add(1),
        Bound::Unbounded => 0,
    };
    let end = match bounds.1 {
        Bound::Included(last) => last.saturating_add(1),
        Bound::Excluded(end) => end,
        Bound::Unbounded => size,
    };
    start..end
}

/// Where the elements of a tensor lie in its buffer, counted in elements.
///
/// Every element lies in the buffer, and two indexes give one element only
/// through a dimension of stride 0. The offset and each stride fit in the
/// 32-bit `uint` with which a kernel counts. Each constructor and each view
/// keeps these properties, so a kernel needs no check of its indexes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Strided {
    pub(crate) shape: Rc<[usize]>,
    pub(crate) strides: Rc<[usize]>,
    pub(crate) offset: usize,
}

impl Strided {
    /// Returns the places of the elements of the shape `shape` in row-major
    /// order without gaps, from the start of a buffer.
    pub(crate) fn whole(shape: &[usize]) -> Result<Self> {
        let (_, strides) = row_major(CREATE, shape)?;
        Ok(Self {
            shape: shape.into(),
            strides: strides.into(),
            offset: 0,
        })
    }

    /// Returns [`Strided::whole`] once `storage`, which holds `len` elements,
    /// holds exactly those of the shape.
    pub(crate) fn over(shape: &[usize], len: usize, storage: &str) -> Result<Self> {
        let whole = Self::whole(shape)?;
        let count = whole.count();
        if count == len {
            return Ok(whole);
        }
        Err(invalid(
            CREATE,
            format!("the shape {shape:?} has {count} elements, and {storage} holds {len}"),
        ))
    }

    /// Returns the number of indexes of the shape.
    pub(crate) fn count(&self) -> usize {
        self.shape.iter().product()
    }

    /// Keeps the indexes `range` of the dimension `dim`.
    pub(crate) fn slice(&self, dim: usize, range: Range<usize>) -> Result<Self> {
        let (Some(&size), Some(&stride)) = (self.shape.get(dim), self.strides.get(dim)) else {
            return Err(self.invalid(&format!(
                "has {} dimensions, counted from 0, and none at the position {dim}",
                self.shape.len()
            )));
        };
        if range.start >= range.end || range.end > size {
            return Err(self.invalid(&format!(
                "has the size {size} in the dimension {dim}, and the range {range:?} is empty or ends past it"
            )));
        }
        let offset = range
            .start
            .checked_mul(stride)
            .and_then(|skipped| self.offset.checked_add(skipped))
            .filter(|&offset| fits(offset))
            .ok_or_else(|| {
                self.invalid(&format!(
                    "starts the range {range:?} past the element {} of its buffer",
                    u32::MAX
                ))
            })?;
        let mut shape = self.shape.to_vec();
        if let Some(size) = shape.get_mut(dim) {
            *size = range.len();
        }
        Ok(Self {
            shape: shape.into(),
            strides: Rc::clone(&self.strides),
            offset,
        })
    }

    /// Puts the dimension `dims[i]` at the position `i`.
    pub(crate) fn permute(&self, dims: &[usize]) -> Result<Self> {
        let mut sorted = dims.to_vec();
        sorted.sort_unstable();
        if !sorted.into_iter().eq(0..self.shape.len()) {
            return Err(self.invalid(&format!(
                "has {} dimensions, and {dims:?} does not name each one once",
                self.shape.len()
            )));
        }
        Ok(Self {
            shape: dims.iter().map(|&dim| self.shape[dim]).collect(),
            strides: dims.iter().map(|&dim| self.strides[dim]).collect(),
            offset: self.offset,
        })
    }

    /// Gives the elements the shape `shape` in the same row-major order.
    pub(crate) fn reshape(&self, shape: &[usize]) -> Result<Self> {
        let (count, strides) = row_major(VIEW, shape)?;
        if count != self.count() {
            return Err(self.invalid(&format!(
                "has {} elements, and the shape {shape:?} has {count}",
                self.count()
            )));
        }
        if !self.is_contiguous() {
            return Err(self.invalid(
                "does not lie in its buffer in row-major order without gaps, so it cannot take another shape without a copy",
            ));
        }
        Ok(Self {
            shape: shape.into(),
            strides: strides.into(),
            offset: self.offset,
        })
    }

    /// Repeats the elements along each dimension of size 1 and each missing
    /// first dimension, up to the shape `shape`.
    pub(crate) fn broadcast_to(&self, shape: &[usize]) -> Result<Self> {
        row_major(VIEW, shape)?;
        let stretches = |(&from, &to): (&usize, &usize)| from == to || from == 1;
        let Some(added) = shape
            .len()
            .checked_sub(self.shape.len())
            .filter(|&added| self.shape.iter().zip(&shape[added..]).all(stretches))
        else {
            return Err(self.invalid(&format!(
                "does not stretch to the shape {shape:?}, because only a dimension of size 1 or a missing first one does"
            )));
        };
        let kept = self
            .shape
            .iter()
            .zip(&shape[added..])
            .zip(self.strides.iter())
            .map(|((from, to), &stride)| if from == to { stride } else { 0 });
        Ok(Self {
            shape: shape.into(),
            strides: std::iter::repeat_n(0, added).chain(kept).collect(),
            offset: self.offset,
        })
    }

    /// Checks that a write of `len` elements gives each element of the tensor
    /// one value.
    pub(super) fn check_write(&self, len: usize) -> Result<()> {
        let shape = &self.shape;
        let count = self.count();
        if len != count {
            return Err(invalid(
                WRITE,
                format!("the shape {shape:?} has {count} elements, and the slice holds {len}"),
            ));
        }
        if self.repeats() {
            return Err(invalid(
                WRITE,
                format!(
                    "the tensor of the shape {shape:?} repeats its elements along a dimension, so the slice holds several values for one element"
                ),
            ));
        }
        Ok(())
    }

    /// Returns whether two indexes give one element.
    pub(crate) fn repeats(&self) -> bool {
        self.dimensions().any(|(_, stride)| stride == 0)
    }

    /// Returns whether the elements lie in the buffer in row-major order
    /// without gaps.
    pub(crate) fn is_contiguous(&self) -> bool {
        self.runs().len == self.count()
    }

    /// Returns the part of the buffer from the first to the last element.
    pub(crate) fn span(&self) -> Range<usize> {
        let last: usize = self
            .dimensions()
            .map(|(size, stride)| (size - 1) * stride)
            .sum();
        self.offset..self.offset + last + 1
    }

    /// Returns the runs of the elements in row-major order of the shape.
    pub(super) fn runs(&self) -> Runs {
        Runs::of(self.dimensions().collect(), self.offset)
    }

    /// Returns the runs that hold every element once, in no particular order
    /// of the indexes.
    pub(super) fn distinct_runs(&self) -> Runs {
        let mut dimensions: Vec<(usize, usize)> = self
            .dimensions()
            .filter(|&(_, stride)| stride > 0)
            .collect();
        dimensions.sort_unstable_by_key(|&(_, stride)| std::cmp::Reverse(stride));
        Runs::of(dimensions, self.offset)
    }

    /// Returns the size and the stride of each dimension that has more than
    /// one index.
    fn dimensions(&self) -> impl Iterator<Item = (usize, usize)> {
        self.shape
            .iter()
            .copied()
            .zip(self.strides.iter().copied())
            .filter(|&(size, _)| size > 1)
    }

    /// Returns an error about the tensor, of which `detail` says what is
    /// wrong.
    fn invalid(&self, detail: &str) -> Error {
        invalid(
            VIEW,
            format!("the tensor of the shape {:?} {detail}", self.shape),
        )
    }
}

/// The elements of a tensor as pieces of equal length without gaps.
#[derive(Clone, Debug)]
pub(super) struct Runs {
    /// The number of elements of each run.
    pub(super) len: usize,
    offset: usize,
    /// The size and the stride of each dimension between the runs.
    outer: Vec<(usize, usize)>,
}

impl Runs {
    /// Returns the runs of `dimensions`, each a size and a stride, from the
    /// outermost to the innermost.
    fn of(mut dimensions: Vec<(usize, usize)>, offset: usize) -> Self {
        let mut len = 1;
        while let Some((size, _)) = dimensions.pop_if(|&mut (_, stride)| stride == len) {
            len *= size;
        }
        Self {
            len,
            offset,
            outer: dimensions,
        }
    }

    /// Returns the position in the buffer of the first element of each run,
    /// with the last dimension between the runs varying fastest.
    pub(super) fn starts(&self) -> impl Iterator<Item = usize> {
        let count: usize = self.outer.iter().map(|&(size, _)| size).product();
        (0..count).map(|run| {
            let (start, _) = self
                .outer
                .iter()
                .rev()
                .fold((self.offset, run), |(start, rest), &(size, stride)| {
                    (start + rest % size * stride, rest / size)
                });
            start
        })
    }

    /// Returns the positions in the buffer of the elements of each run, cut
    /// into pieces of at most `most` elements.
    pub(super) fn pieces(&self, most: usize) -> impl Iterator<Item = Range<usize>> {
        self.starts().flat_map(move |start| {
            let end = start + self.len;
            (start..end)
                .step_by(most)
                .map(move |piece| piece..end.min(piece + most))
        })
    }
}

/// Returns whether a kernel can count to `count` with a 32-bit `uint`.
fn fits(count: usize) -> bool {
    u32::try_from(count).is_ok()
}

/// Returns `place`, the offset or a stride of a [`Strided`], as the `uint`
/// that a kernel takes.
#[expect(
    clippy::expect_used,
    reason = "every constructor and every view refuses a place past the largest u32"
)]
pub(crate) fn kernel_uint(place: usize) -> u32 {
    u32::try_from(place).expect("internal error: a place in a tensor fits in a u32")
}

fn invalid(operation: &'static str, detail: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, operation).with_detail(detail)
}

/// Returns the number of elements of a tensor of the shape `shape`, which is
/// 1 for the empty shape, and the strides of one whose elements lie in
/// row-major order without gaps. A kernel counts the elements with a 32-bit
/// `uint`, so there are at most as many as it holds.
fn row_major(operation: &'static str, shape: &[usize]) -> Result<(usize, Vec<usize>)> {
    if shape.contains(&0) {
        return Err(invalid(
            operation,
            format!("the shape {shape:?} has a dimension of size 0"),
        ));
    }
    let mut strides = vec![1; shape.len()];
    let mut count = 1_usize;
    for (stride, &size) in strides.iter_mut().zip(shape).rev() {
        *stride = count;
        count = count
            .checked_mul(size)
            .filter(|&count| fits(count))
            .ok_or_else(|| {
                invalid(
                    operation,
                    format!("the shape {shape:?} has more than {} elements", u32::MAX),
                )
            })?;
    }
    Ok((count, strides))
}

#[cfg(test)]
mod tests;
