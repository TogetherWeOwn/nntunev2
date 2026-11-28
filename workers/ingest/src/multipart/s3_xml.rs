use xml::{name::OwnedName, reader::XmlEvent::*, EventReader};

use super::{s3_receipt_reader, S3_XML_NAMESPACE};

// S3 listing metadata can contain nested Owner and Initiator records. Bound
// depth and read identity fields only as unique, direct, scalar children.
pub(super) struct Element {
    pub(super) name: String,
    value: String,
    pub(super) children: Vec<Self>,
}

impl Element {
    pub(super) fn document(body: &[u8], expected: &str) -> Result<Self, ()> {
        let mut reader = s3_receipt_reader(body).map_err(|_| ())?;
        loop {
            match reader.next().map_err(|_| ())? {
                StartDocument { .. } | Whitespace(_) => {}
                StartElement { name, .. }
                    if name.local_name == expected
                        && matches!(name.namespace.as_deref(), None | Some(S3_XML_NAMESPACE)) =>
                {
                    let root = Self::read(&mut reader, name, 3)?;
                    loop {
                        match reader.next().map_err(|_| ())? {
                            EndDocument => return Ok(root),
                            Whitespace(_) => {}
                            _ => return Err(()),
                        }
                    }
                }
                _ => return Err(()),
            }
        }
    }

    fn read(reader: &mut EventReader<&[u8]>, name: OwnedName, depth: u8) -> Result<Self, ()> {
        let (mut value, mut children) = (String::new(), Vec::new());
        loop {
            match reader.next().map_err(|_| ())? {
                StartElement { name: child, .. }
                    if depth > 0
                        && child.namespace == name.namespace
                        && child.local_name != "Error" =>
                {
                    children.push(Self::read(reader, child, depth - 1)?)
                }
                Characters(text) | Whitespace(text) => value.push_str(&text),
                EndElement { .. } if children.is_empty() || value.trim().is_empty() => {
                    return Ok(Self {
                        name: name.local_name,
                        value,
                        children,
                    });
                }
                _ => return Err(()),
            }
        }
    }

    pub(super) fn field(&self, name: &str) -> Result<Option<&str>, ()> {
        let mut matches = self.children.iter().filter(|child| child.name == name);
        match (matches.next(), matches.next()) {
            (Some(child), None) if child.children.is_empty() => Ok(Some(&child.value)),
            (None, None) => Ok(None),
            _ => Err(()),
        }
    }
}
