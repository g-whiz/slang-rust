//! The reading of the arguments of `fit-function` and the check of its last
//! losses, which need no device and which the tests also compile.

use std::error::Error;
use std::ffi::OsString;

/// The largest mean loss of a successful fit.
pub(crate) const LOSS_BOUND: f32 = 0.001;

/// How the layers of the network compute.
pub(crate) enum Mode {
    /// With loops of plain Slang.
    Plain,
    /// With a cooperative vector in the middle layer.
    Cooperative,
}

/// Reads the arguments and returns the mode, or `None` when they ask for the
/// usage text.
pub(crate) fn parse_args(
    args: impl IntoIterator<Item = OsString>,
) -> Result<Option<Mode>, Box<dyn Error>> {
    let mut mode = Mode::Plain;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--mode") => {
                mode = match args.next().as_ref().and_then(|mode| mode.to_str()) {
                    Some("plain") => Mode::Plain,
                    Some("cooperative") => Mode::Cooperative,
                    _ => return Err("--mode needs plain or cooperative".into()),
                };
            }
            _ => {
                return Err(
                    format!("unknown argument `{}`, see --help", arg.to_string_lossy()).into(),
                );
            }
        }
    }
    Ok(Some(mode))
}

/// Returns the lowest of `losses`, the mean losses of the last steps, or an
/// error when it is above [`LOSS_BOUND`] or when any of them is not a number.
pub(crate) fn check_fit(losses: &[f32]) -> Result<f32, String> {
    if losses.iter().any(|loss| loss.is_nan()) {
        return Err("the network does not fit the function: a loss is not a number".to_owned());
    }
    let lowest = losses.iter().copied().fold(f32::INFINITY, f32::min);
    if lowest > LOSS_BOUND {
        return Err(format!(
            "the network does not fit the function: the loss {lowest:e} is above {LOSS_BOUND:e}"
        ));
    }
    Ok(lowest)
}
