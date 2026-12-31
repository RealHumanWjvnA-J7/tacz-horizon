//! Risers and other adapters between a gun and an attachment, and an attachment's other looks
//! (`SlotAdapterHelper`, `CommonSlotAdapterIndex`, `CommonAttachmentVariantIndex`).
//!
//! A gun has an adapter when its `allow_attachments` tag names, at its top, a tag under `adapter/`.
//! With one chosen, the slot takes what the adapter allows and no longer what the gun does.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use super::ResourceId;
use super::item_data::AttachmentType;
use super::store::GunPackStore;

/// Entry from `data/<ns>/index/slot_adapters/<id>.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SlotAdapterIndex {
    #[serde(default)]
    pub name: String,
    pub display: ResourceId,
    pub data: ResourceId,
    #[serde(default)]
    pub tooltip: Option<String>,
    pub slot: AttachmentType,
    /// Attachments, and tags of them after a `#`.
    #[serde(default)]
    pub allowed_attachments: Vec<String>,
    #[serde(default)]
    pub sort: i32,
}
impl SlotAdapterIndex {
    pub fn allows(&self, store: &GunPackStore, attachment: &ResourceId) -> bool {
        self.allowed_attachments.iter().any(|a| match a.strip_prefix('#') {
            Some(tag) => ResourceId::parse(tag)
                .is_ok_and(|tag| store.allow_attachment_tags.has(&tag, attachment)),
            None => ResourceId::parse(a).is_ok_and(|id| id == *attachment),
        })
    }
}

/// Entry from `data/<ns>/index/attachment_variants/<id>.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AttachmentVariantIndex {
    #[serde(default)]
    pub name: String,
    pub display: ResourceId,
    pub data: ResourceId,
    #[serde(default)]
    pub tooltip: Option<String>,
    #[serde(default)]
    pub targets: Vec<ResourceId>,
    #[serde(default)]
    pub target_tags: Vec<ResourceId>,
    #[serde(default)]
    pub sort: i32,
}
impl AttachmentVariantIndex {
    pub fn applies_to(&self, store: &GunPackStore, attachment: &ResourceId) -> bool {
        self.targets.contains(attachment)
            || self.target_tags.iter().any(|t| store.allow_attachment_tags.has(t, attachment))
    }
}

/// The adapters a gun has for a slot, in the order its tags name them.
pub fn adapters_for<'a>(
    store: &'a GunPackStore,
    gun: &ResourceId,
    slot: AttachmentType,
) -> Vec<(&'a ResourceId, &'a SlotAdapterIndex)> {
    let mut out: Vec<(&ResourceId, &SlotAdapterIndex)> = Vec::new();
    let tags = store.allow_attachment_tags.tags();
    let Some(allowed) = ResourceId::new(gun.namespace(), format!("allow_attachments/{}", gun.path()))
        .ok()
        .and_then(|t| tags.get(&t))
    else {
        return out;
    };
    let tag_of = |s: &str| ResourceId::parse(s.trim().strip_prefix('#')?).ok();
    let mut open: Vec<ResourceId> = allowed
        .iter()
        .filter_map(|s| tag_of(s))
        .filter(|t| t.path().starts_with("adapter/"))
        .collect();
    open.reverse();
    let mut seen = HashSet::new();
    while let Some(tag) = open.pop() {
        if !seen.insert(tag.clone()) {
            continue;
        }
        for name in tags.get(&tag).into_iter().flatten() {
            if let Some(nested) = tag_of(name) {
                open.push(nested);
            } else if let Ok(id) = ResourceId::parse(name.trim())
                && let Some((id, index)) = store.slot_adapters_index.get_key_value(&id)
                && index.slot == slot
                && !out.iter().any(|(known, _)| *known == id)
            {
                out.push((id, index));
            }
        }
    }
    out
}

/// The adapter chosen for a slot, if the gun has it.
pub fn chosen_adapter<'a>(
    store: &'a GunPackStore,
    gun: &ResourceId,
    chosen: &BTreeMap<AttachmentType, ResourceId>,
    slot: AttachmentType,
) -> Option<(&'a ResourceId, &'a SlotAdapterIndex)> {
    let id = chosen.get(&slot)?;
    adapters_for(store, gun, slot).into_iter().find(|(a, _)| *a == id)
}

/// Whether the gun takes the attachment without an adapter.
pub fn allows_direct(store: &GunPackStore, gun: &ResourceId, attachment: &ResourceId) -> bool {
    store.allow_attachment_tags.check_attachment_allowed(gun, attachment)
}

/// Whether `attachment` goes into a gun's `slot` as it is now.
pub fn fits(
    store: &GunPackStore,
    gun: &ResourceId,
    chosen: &BTreeMap<AttachmentType, ResourceId>,
    attachment: &ResourceId,
    slot: AttachmentType,
) -> bool {
    let has_slot = store.get_gun_data(gun).is_some_and(|d| d.allow_attachment_types.contains(&slot));
    let is_kind = store.attachments_index.get(attachment).is_some_and(|i| i.attachment_type == slot);
    has_slot
        && is_kind
        && match chosen_adapter(store, gun, chosen, slot) {
            Some((_, adapter)) => adapter.allows(store, attachment),
            None => allows_direct(store, gun, attachment),
        }
}
