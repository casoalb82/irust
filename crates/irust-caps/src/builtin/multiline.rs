use crate::capability::Capability;

/// `draft/multiline`: several lines sent and received as one message. The
/// limits come with the cap's value; `irust-core::multiline` does the work.
#[derive(Default)]
pub struct Multiline;

impl Capability for Multiline {
    fn name(&self) -> &str {
        "draft/multiline"
    }
}
