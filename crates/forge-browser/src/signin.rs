use crate::cdp::{BoxFuture, CdpError, CdpLink, CdpSession};

pub trait SignIns: Send + Sync {
    /// Labels available for one origin. Labels are safe to show to the model; values are not.
    fn labels(&self, origin: &str) -> Vec<String>;

    /// Inject one labelled sign-in inside the daemon. No value is returned or logged.
    fn inject<'a>(
        &'a self,
        cdp: &'a dyn CdpLink,
        tab: CdpSession,
        label: &'a str,
    ) -> BoxFuture<'a, Result<(), CdpError>>;
}

pub struct NoSignIns;

impl SignIns for NoSignIns {
    fn labels(&self, _origin: &str) -> Vec<String> {
        Vec::new()
    }

    fn inject<'a>(
        &'a self,
        _cdp: &'a dyn CdpLink,
        _tab: CdpSession,
        label: &'a str,
    ) -> BoxFuture<'a, Result<(), CdpError>> {
        Box::pin(async move {
            Err(CdpError::Chrome(format!(
                "no saved sign-in named {label} is available"
            )))
        })
    }
}
