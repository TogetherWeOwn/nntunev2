//! Artwork source selection and bounded acquisition.
mod upstream;
pub use upstream::load;

use worker::{Conditional, Object};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Release,
    ReleaseGroup,
    Artist,
}

#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub kind: Kind,
    pub mbid: &'a str,
}

impl<'a> Target<'a> {
    fn kind_path(self) -> &'static str {
        match self.kind {
            Kind::Release => "release",
            Kind::ReleaseGroup => "release-group",
            Kind::Artist => "artist",
        }
    }
}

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
