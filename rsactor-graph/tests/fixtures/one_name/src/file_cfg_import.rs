mod counter;
#[cfg(feature = "metrics")]
use metrics::counter;

pub fn go() {
    crate::spawn::<counter::Worker>(read());
}
