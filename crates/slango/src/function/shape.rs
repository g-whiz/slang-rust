use super::generate::GROUP_SIZE;
use crate::call::{Subject, check_workgroups};
use crate::error::Result;
use crate::tensor::Strided;

/// The largest number of dimensions of a call.
const MAX_RANK: usize = 8;

/// The largest number of elements of a call, which keeps the number of every
/// thread of its dispatch within a `uint`, also of the threads past the last
/// element.
const MAX_ELEMENTS: u32 = 1 << 31;

/// A tensor of a parameter, as the shape of a call sees it.
#[derive(Clone, Debug)]
pub(super) struct Participant<'a> {
    /// The parameter, for an error.
    pub(super) what: String,
    /// The sizes of the dimensions before those of the type of the parameter.
    pub(super) leading: &'a [usize],
    /// The dimension of the call that each leading dimension is, where the
    /// caller gave one.
    pub(super) map: Option<&'a [usize]>,
    /// What the call writes along these dimensions, which is the tensor
    /// itself or its gradient, with a description for an error.
    pub(super) written: Option<(String, &'a Strided)>,
}

/// The sizes of the dimensions of a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CallShape {
    pub(super) sizes: Vec<usize>,
    /// For each tensor, the dimension of the call that each of its leading
    /// dimensions is.
    pub(super) leading: Vec<Vec<usize>>,
}

impl CallShape {
    /// Returns the shape of a call of `subject` with the tensors `tensors`,
    /// where a size of 1 stretches to that of another tensor, and checks that
    /// each tensor that the call writes has a place for each of its elements.
    pub(super) fn of(subject: Subject<'_>, tensors: &[Participant<'_>]) -> Result<Self> {
        let mut rank = 0;
        for tensor in tensors {
            check_map(subject, tensor)?;
            rank = tensor
                .map
                .and_then(|map| map.iter().map(|dimension| dimension + 1).max())
                .unwrap_or(tensor.leading.len())
                .max(rank);
        }
        let leading: Vec<Vec<usize>> = tensors
            .iter()
            .map(|tensor| match tensor.map {
                Some(map) => map.to_vec(),
                None => (rank - tensor.leading.len()..rank).collect(),
            })
            .collect();
        let sizes = (0..rank)
            .map(|dimension| {
                let given = tensors
                    .iter()
                    .zip(&leading)
                    .filter_map(|(tensor, leading)| {
                        let position = leading.iter().position(|of| *of == dimension)?;
                        Some((tensor.what.as_str(), tensor.leading[position]))
                    });
                size(subject, dimension, given)
            })
            .collect::<Result<_>>()?;
        let shape = Self { sizes, leading };
        for (tensor, leading) in tensors.iter().zip(&shape.leading) {
            if let Some((what, strided)) = &tensor.written {
                shape.check_written(subject, what, strided, leading)?;
            }
        }
        Ok(shape)
    }

    /// Checks that a tensor for the parameter `what`, which the call writes,
    /// has one element for each element of the call. Its leading dimensions
    /// are the dimensions `leading` of the call.
    fn check_written(
        &self,
        subject: Subject<'_>,
        what: &str,
        tensor: &Strided,
        leading: &[usize],
    ) -> Result<()> {
        let stretches = self.sizes.iter().enumerate().any(|(dimension, &size)| {
            let own = leading
                .iter()
                .zip(&*tensor.shape)
                .find(|(of, _)| **of == dimension)
                .map_or(1, |(_, &own)| own);
            own != size
        });
        if stretches {
            return Err(subject.invalid(format!(
                "the call of {subject} has the shape {:?} and writes {what} for each element, and the tensor of the shape {:?} has no separate place for each",
                self.sizes, tensor.shape
            )));
        }
        check_distinct(subject, what, tensor)
    }

    /// Checks that a tensor for the return value has the shape of the call and
    /// then the dimensions `trailing` of the return type `ty`, where first
    /// dimensions of size 1 may be missing.
    pub(super) fn check_result(
        &self,
        subject: Subject<'_>,
        ty: &str,
        tensor: &Strided,
        trailing: &[usize],
    ) -> Result<()> {
        let whole = [&*self.sizes, trailing].concat();
        let fits = tensor.shape.len() >= trailing.len()
            && whole
                .strip_suffix(&*tensor.shape)
                .is_some_and(|missing| missing.iter().all(|&size| size == 1));
        if !fits {
            return Err(subject.invalid(format!(
                "the result of {subject} has the Slang type `{ty}`, which takes a tensor of the shape {whole:?} in this call, and the tensor has the shape {:?}",
                tensor.shape
            )));
        }
        check_distinct(subject, "the result", tensor)
    }

    /// Checks that a tensor for the cotangent of the return value has, before
    /// the dimensions `trailing` of the return type `ty`, sizes that are 1 or
    /// those of the last dimensions of the call.
    pub(super) fn check_cotangent(
        &self,
        subject: Subject<'_>,
        ty: &str,
        tensor: &Strided,
        trailing: &[usize],
    ) -> Result<()> {
        let fits = tensor.shape.strip_suffix(trailing).is_some_and(|leading| {
            leading.len() <= self.sizes.len()
                && leading
                    .iter()
                    .rev()
                    .zip(self.sizes.iter().rev())
                    .all(|(&own, &size)| own == 1 || own == size)
        });
        if !fits {
            return Err(subject.invalid(format!(
                "the cotangent of {subject} has the Slang type `{ty}`, which takes a tensor that stretches to the shape {:?} in this call, and the tensor has the shape {:?}",
                [&*self.sizes, trailing].concat(),
                tensor.shape
            )));
        }
        Ok(())
    }
}

/// Checks that a tensor that the call writes repeats no element.
fn check_distinct(subject: Subject<'_>, what: &str, tensor: &Strided) -> Result<()> {
    if tensor.repeats() {
        return Err(subject.invalid(format!(
            "the call of {subject} writes {what}, and its tensor of the shape {:?} repeats its elements along a dimension",
            tensor.shape
        )));
    }
    Ok(())
}

/// Checks that the leading dimensions of `tensor` are distinct dimensions of a
/// call of at most [`MAX_RANK`] dimensions.
fn check_map(subject: Subject<'_>, tensor: &Participant<'_>) -> Result<()> {
    let Participant {
        what, leading, map, ..
    } = tensor;
    let Some(map) = map else {
        if leading.len() > MAX_RANK {
            return Err(subject.invalid(format!(
                "the tensor for {what} of {subject} has {} dimensions before those of the type, and a call has at most {MAX_RANK} dimensions",
                leading.len()
            )));
        }
        return Ok(());
    };
    if map.len() != leading.len() {
        return Err(subject.invalid(format!(
            "the call of {subject} maps {what} to the dimensions {map:?}, and the tensor has {} dimensions before those of the type",
            leading.len()
        )));
    }
    for (position, dimension) in map.iter().enumerate() {
        if *dimension >= MAX_RANK {
            return Err(subject.invalid(format!(
                "the call of {subject} maps {what} to the dimension {dimension}, and a call has at most {MAX_RANK} dimensions, of which the first is 0"
            )));
        }
        if map[..position].contains(dimension) {
            return Err(subject.invalid(format!(
                "the call of {subject} maps {what} to the dimension {dimension} twice"
            )));
        }
    }
    Ok(())
}

/// Returns the size of the dimension `dimension` of a call from the
/// parameters whose tensors have it, each with its size there.
fn size<'a>(
    subject: Subject<'_>,
    dimension: usize,
    given: impl Iterator<Item = (&'a str, usize)>,
) -> Result<usize> {
    let mut found: Option<(&str, usize)> = None;
    for (what, size) in given {
        match found {
            Some((first, other)) if other != 1 && size != 1 && other != size => {
                return Err(subject.invalid(format!(
                    "the dimension {dimension} of the call of {subject} has the size {other} in the tensor for {first} and the size {size} in the tensor for {what}, and only a size of 1 stretches"
                )));
            }
            Some((_, other)) if other != 1 => {}
            _ => found = Some((what, size)),
        }
    }
    found.map(|(_, size)| size).ok_or_else(|| {
        subject.invalid(format!(
            "no tensor of the call of {subject} has the dimension {dimension} of the call, although one has a later dimension"
        ))
    })
}

/// The dispatch of a call of a function or of a step of an optimizer, whose
/// kernel runs groups of [`GROUP_SIZE`] threads along the first axis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Grid {
    /// The size of each dimension of the call.
    pub(crate) sizes: Vec<u32>,
    /// The number of elements of the call.
    pub(crate) count: u32,
    pub(crate) groups: [u32; 3],
    /// The number of threads along the first axis.
    pub(crate) row: u32,
}

impl Grid {
    /// Returns the dispatch of a call of the shape `sizes` on a device that
    /// takes at most `limits` thread groups along each axis. Groups that do
    /// not fit along the first axis go into further rows along the second.
    pub(crate) fn of(subject: Subject<'_>, sizes: &[usize], limits: [u32; 3]) -> Result<Self> {
        let too_many = || {
            subject.invalid(format!(
                "the call of {subject} has the shape {sizes:?}, which has more than {MAX_ELEMENTS} elements"
            ))
        };
        let sizes = sizes
            .iter()
            .map(|&size| u32::try_from(size).ok())
            .collect::<Option<Vec<u32>>>()
            .ok_or_else(too_many)?;
        let count = sizes
            .iter()
            .try_fold(1_u32, |count, &size| count.checked_mul(size))
            .filter(|&count| count <= MAX_ELEMENTS)
            .ok_or_else(too_many)?;
        let needed = count.div_ceil(GROUP_SIZE);
        let first = needed.min(limits[0].max(1));
        let groups = [first, needed.div_ceil(first), 1];
        check_workgroups(subject, groups, limits)?;
        Ok(Self {
            sizes,
            count,
            groups,
            row: first * GROUP_SIZE,
        })
    }
}

#[cfg(test)]
mod tests;
