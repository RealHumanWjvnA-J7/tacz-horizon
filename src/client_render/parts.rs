//! Which parts of a gun's model are seen, and as what: the rules `BedrockGunModel` sets for bones of
//! certain names. Every other bone is drawn.

use super::mounted::Mounted;
use crate::gunpack::item_data::AttachmentType;

/// What becomes of a bone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// It and what is under it is drawn.
    Seen,
    /// Neither is.
    Hidden,
    /// An attachment is drawn in its place.
    Place(AttachmentType),
    /// The player's arm is.
    Hand { left: bool },
    Flash,
    /// Where the gun's shells come out, by their number.
    Shell(usize),
    /// A second magazine, like the one in the gun.
    SecondMagazine,
}

/// What the rules go by.
#[derive(Clone, Copy)]
pub struct Seen<'a> {
    pub mounted: &'a [Mounted],
    pub ammo: u32,
    pub chambered: bool,
    /// The animation moves the second magazine: it isn't there otherwise.
    pub second_magazine: bool,
}

impl<'a> Seen<'a> {
    /// A gun whose animation isn't seen.
    pub fn outside(ammo: u32, chambered: bool, mounted: &'a [Mounted]) -> Self {
        Self { mounted, ammo, chambered, second_magazine: false }
    }

    /// The rule for the bone `name`, which hangs on the bone `parent`.
    pub fn part(&self, name: &str, parent: Option<&str>) -> Part {
        let on = |kind| self.mounted.iter().find(|m| m.kind == kind);
        let when = |seen: bool| if seen { Part::Seen } else { Part::Hidden };
        let scope = on(AttachmentType::Scope);
        let level = on(AttachmentType::ExtendedMag).map_or(0, |m| m.level);
        let rail = on(AttachmentType::Laser).is_some() || on(AttachmentType::Grip).is_some();
        if parent == Some("attachment_adapter") {
            return when(self.mounted.iter().any(|m| m.adapter.as_deref() == Some(name)));
        }
        match name {
            "lefthand_pos" => Part::Hand { left: true },
            "righthand_pos" => Part::Hand { left: false },
            "muzzle_flash" => Part::Flash,
            "bullet_in_barrel" => when(self.chambered),
            "bullet_in_mag" | "bullet_chain" => when(self.ammo > 0),
            "mount" => when(scope.is_some_and(|m| m.show_mount)),
            "sight_folded" => when(scope.is_some()),
            "carry" | "sight" => when(scope.is_none()),
            "mag_standard" => when(level == 0),
            "mag_extended_1" => when(level == 1),
            "mag_extended_2" => when(level == 2),
            "mag_extended_3" => when(level == 3),
            "additional_magazine" if self.second_magazine => Part::SecondMagazine,
            "additional_magazine" => Part::Hidden,
            "handguard_default" => when(!rail),
            "handguard_tactical" => when(rail),
            "shell" => Part::Shell(0),
            _ => {
                if let Some(n) = name.strip_prefix("shell_").and_then(|n| n.parse().ok()) {
                    return Part::Shell(n);
                }
                let kind_of = |s: &str| {
                    Some(match s {
                        "muzzle" => AttachmentType::Muzzle,
                        "stock" => AttachmentType::Stock,
                        "grip" => AttachmentType::Grip,
                        "laser" => AttachmentType::Laser,
                        "extended_mag" => AttachmentType::ExtendedMag,
                        _ => return None,
                    })
                };
                if let Some(kind) = name.strip_suffix("_pos").and_then(kind_of) {
                    return Part::Place(kind);
                }
                match name.strip_suffix("_default").and_then(kind_of) {
                    // Some muzzle devices leave the gun's own to be seen.
                    Some(kind) => when(on(kind).is_none_or(|m| m.shows_muzzle)),
                    None => Part::Seen,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bones_follow_what_is_on_the_gun() {
        let bare = Seen { mounted: &[], ammo: 0, chambered: false, second_magazine: false };
        // A shell in the hand is there however empty the gun is.
        for name in ["bullet", "bullet2", "shell2", "bullet_shell", "root", "stock_default", "sight", "carry"] {
            assert_eq!(bare.part(name, None), Part::Seen, "{name}");
        }
        for name in ["bullet_in_mag", "bullet_in_barrel", "mount", "sight_folded", "mag_extended_1", "handguard_tactical"] {
            assert_eq!(bare.part(name, None), Part::Hidden, "{name}");
        }
        assert_eq!(bare.part("ar_stock_adapter", Some("attachment_adapter")), Part::Hidden);
        assert_eq!(bare.part("ar_stock_adapter", Some("gun")), Part::Seen);
        assert_eq!(bare.part("shell_2", None), Part::Shell(2));
        assert_eq!(bare.part("stock_pos", None), Part::Place(AttachmentType::Stock));

        let on = |kind| Mounted { level: 2, adapter: Some("ar_stock_adapter".into()), ..Mounted::bare(kind) };
        let all = [AttachmentType::Scope, AttachmentType::Stock, AttachmentType::Laser, AttachmentType::ExtendedMag].map(on);
        let full = Seen { mounted: &all, ammo: 1, chambered: true, second_magazine: true };
        for name in ["bullet_in_mag", "bullet_in_barrel", "mount", "sight_folded", "mag_extended_2", "handguard_tactical"] {
            assert_eq!(full.part(name, None), Part::Seen, "{name}");
        }
        for name in ["stock_default", "sight", "carry", "mag_standard", "mag_extended_1", "handguard_default"] {
            assert_eq!(full.part(name, None), Part::Hidden, "{name}");
        }
        assert_eq!(full.part("ar_stock_adapter", Some("attachment_adapter")), Part::Seen);
        assert_eq!(full.part("additional_magazine", None), Part::SecondMagazine);
    }
}
