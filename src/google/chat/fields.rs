//! Chat responses include rich content even when the caller only needs
//! marker counts or attachment references. Select fields before allocating
//! a message tree, while still validating the complete JSON response.
use crate::services::fields::{Fields, Shape::*};

const NAME: Fields = &[("name", Keep)];
const USER: Fields = &[("name", Keep), ("displayName", Keep), ("type", Keep)];
const SPACE: Fields = &[
    ("name", Keep),
    ("displayName", Keep),
    ("spaceType", Keep),
    ("type", Keep),
    ("spaceDetails", Object(&[("description", Keep)])),
];
const MEMBER: Fields = &[
    ("name", Keep),
    ("member", Object(USER)),
    ("state", Keep),
    ("role", Keep),
];

pub(super) const ATTACHMENT: Fields = &[
    ("name", Keep),
    ("contentName", Keep),
    ("contentType", Keep),
    ("source", Keep),
    ("attachmentDataRef", Object(&[("resourceName", Keep)])),
    ("driveDataRef", Object(&[("driveFileId", Keep)])),
    ("downloadUri", Keep),
    ("thumbnailUri", Keep),
];

pub(super) fn message_fields(json: bool) -> Fields {
    if json { MESSAGE } else { TEXT }
}
const MESSAGE: Fields = &[
    ("name", Keep),
    ("createTime", Keep),
    ("lastUpdateTime", Keep),
    ("text", Keep),
    ("thread", Object(NAME)),
    ("sender", Object(USER)),
    ("attachment", Rows(ATTACHMENT)),
    ("cardsV2", Output),
    ("annotations", Output),
    ("attachedGifs", Output),
];
const TEXT: Fields = &[
    ("name", Keep),
    ("createTime", Keep),
    ("lastUpdateTime", Keep),
    ("text", Keep),
    ("thread", Object(NAME)),
    ("sender", Object(USER)),
    ("attachment", Rows(ATTACHMENT)),
    ("cardsV2", Length),
    ("attachedGifs", Length),
];
const EXPORT: Fields = &[
    ("name", Keep),
    ("createTime", Keep),
    ("sender", Object(USER)),
    ("attachment", Rows(ATTACHMENT)),
];

pub(super) const SPACES: Fields = &[("spaces", Rows(SPACE)), ("nextPageToken", Keep)];
pub(super) const MEMBERS: Fields = &[("memberships", Rows(MEMBER)), ("nextPageToken", Keep)];
pub(super) const EXPORT_PAGE: Fields = &[("messages", Rows(EXPORT)), ("nextPageToken", Keep)];
pub(super) fn messages(json: bool) -> Fields {
    if json {
        &[("messages", Rows(MESSAGE)), ("nextPageToken", Keep)]
    } else {
        &[("messages", Rows(TEXT)), ("nextPageToken", Keep)]
    }
}

const CONTACT: Fields = &[
    ("resourceName", Keep),
    ("names", Rows(&[("displayName", Keep)])),
    ("emailAddresses", Rows(&[("value", Keep)])),
    ("metadata", Object(&[("deleted", Keep)])),
];
pub(super) const DIRECTORY: Fields = &[
    ("people", Rows(CONTACT)),
    ("nextSyncToken", Keep),
    ("nextPageToken", Keep),
];
pub(super) const PERSON: Fields = &[
    ("names", Rows(&[("displayName", Keep)])),
    ("emailAddresses", Rows(&[("value", Keep)])),
    ("photos", Rows(&[("url", Keep)])),
    ("phoneNumbers", Rows(&[("value", Keep)])),
    (
        "organizations",
        Rows(&[("title", Keep), ("department", Keep), ("name", Keep)]),
    ),
    ("locations", Rows(&[("value", Keep)])),
];
pub(super) const DM: Fields = &[("name", Keep), ("displayName", Keep)];
