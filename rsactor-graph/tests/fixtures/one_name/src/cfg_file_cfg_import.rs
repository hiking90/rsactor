// Its `cfg` is in the file.
mod sys;
#[cfg(not(unix))]
use portable::sys;

pub fn go() {
    crate::spawn::<sys::Worker>(read());
}
