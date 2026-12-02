//! Artwork source selection and bounded acquisition.
mod upstream;
pub use upstream::load;

use worker::{Conditional, Object};

pub struct Image {
    pub bytes: Vec<u8>,
    pub credit: Option<String>,
}

fn only_replace(existing: Option<&Object>) -> Conditional {
    Conditional {
        etag_matches: existing.map(Object::etag),
        etag_does_not_match: existing.is_none().then(|| "*".into()),
        ..Default::default()
    }
}
