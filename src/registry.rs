//! Base content registration for TaCZ items, workbench blocks, and projectile entities.

use std::collections::BTreeMap;

use mod_api::{BlockShapes, BlockStateProperty, PushReaction, RenderShape, Tag};

use crate::workbench::FACINGS;

use crate::client_render::slot_icon::SlotKind;
use mod_api::{
    Block, BlocksEvent, GeneralEntityCategory, GeneralSavePolicy, Item, ItemsEvent, Registrar,
};

/// Base item ID for all modern kinetic firearms (differentiated by item components).
pub const ITEM_MODERN_KINETIC_GUN: &str = "modern_kinetic_gun";

/// Base item ID for all ammunition types.
pub const ITEM_AMMO: &str = "ammo";

/// Base item ID for all gun attachments.
pub const ITEM_ATTACHMENT: &str = "attachment";

/// Workbench block IDs declared in `tacz_default_gun`.
pub const BLOCK_GUN_SMITH_TABLE: &str = "gun_smith_table";
pub const BLOCK_AMMO_WORKBENCH: &str = "ammo_workbench";
pub const BLOCK_ATTACHMENT_WORKBENCH: &str = "attachment_workbench";
/// Shooting range target block (`tacz:target`).
pub const BLOCK_TARGET: &str = "target";

/// General entity type path for kinetic bullets (`tacz:kinetic_bullet`).
pub const ENTITY_KINETIC_BULLET: &str = "kinetic_bullet";

/// Full namespaced entity ID for kinetic bullets.
pub const ENTITY_KINETIC_BULLET_ID: &str = "tacz:kinetic_bullet";

/// Initial wire payload version for `tacz:kinetic_bullet`.
pub const KINETIC_BULLET_PAYLOAD_VERSION: u16 = 1;

/// Hitbox dimensions and network tracking parameters matching TaCZ `EntityKineticBullet`.
pub const KINETIC_BULLET_WIDTH: f64 = 0.0625;
pub const KINETIC_BULLET_HEIGHT: f64 = 0.0625;
pub const KINETIC_BULLET_TRACKING_CHUNKS: i32 = 5;
pub const KINETIC_BULLET_UPDATE_INTERVAL: i32 = 5;

/// Creative tabs and the gunpack content pictured on each, as in TaCZ's `ModCreativeTabs`.
pub const TAB_ICONS: [(&str, SlotKind, &str); 15] = [
    ("ammo", SlotKind::Ammo, "tacz:762x39"),
    ("scope", SlotKind::Attachment, "tacz:scope_acog_ta31"),
    ("muzzle", SlotKind::Attachment, "tacz:muzzle_compensator_trident"),
    ("stock", SlotKind::Attachment, "tacz:stock_militech_b5"),
    ("grip", SlotKind::Attachment, "tacz:grip_magpul_afg_2"),
    ("extended_mag", SlotKind::Attachment, "tacz:extended_mag_3"),
    ("laser", SlotKind::Attachment, "tacz:laser_compact"),
    ("pistol", SlotKind::Gun, "tacz:glock_17"),
    ("sniper", SlotKind::Gun, "tacz:ai_awp"),
    ("dmr", SlotKind::Gun, "tacz:mk14"),
    ("rifle", SlotKind::Gun, "tacz:ak47"),
    ("shotgun", SlotKind::Gun, "tacz:db_short"),
    ("smg", SlotKind::Gun, "tacz:hk_mp5a5"),
    ("rpg", SlotKind::Gun, "tacz:rpg7"),
    ("mg", SlotKind::Gun, "tacz:m249"),
];

/// Declares the TaCZ workbench blocks (each automatically gets a matching block item).
pub fn declare_blocks(event: &mut BlocksEvent<'_>) {
    for block_id in [
        BLOCK_GUN_SMITH_TABLE,
        BLOCK_AMMO_WORKBENCH,
        BLOCK_ATTACHMENT_WORKBENCH,
    ] {
        // Drawn by the mod from the gunpack's model, so the block itself draws nothing and
        // hides no neighbour's face.
        let mut block = Block::new(block_id, "minecraft:crafting_table").with_item(true);
        let values = |v: &[&str]| BlockStateProperty::Enum { values: v.iter().map(|s| (*s).to_owned()).collect() };
        block.state_properties.insert("facing".into(), values(&["north", "south", "west", "east"]));
        block.state_properties.insert("part".into(), values(&["main", "other"]));
        block.default_state.insert("facing".into(), "north".into());
        block.default_state.insert("part".into(), "main".into());
        made(&mut block, 2.0, 3.0, "oak_planks");
        named(
            &mut block,
            match block_id {
                BLOCK_GUN_SMITH_TABLE => "Gun Smith Table",
                BLOCK_AMMO_WORKBENCH => "Ammo Workbench",
                _ => "Attachment Workbench",
            },
        );
        event.blocks.push(block);
    }

}

fn one_of(values: &[&str]) -> BlockStateProperty {
    BlockStateProperty::Enum { values: values.iter().map(|s| (*s).to_owned()).collect() }
}
/// How hard a block is, what it sounds like, and that it draws nothing by itself: the mod does.
fn made(block: &mut Block, hard: f32, tough: f32, sounds: &str) {
    let p = &mut block.properties;
    p.render_shape = Some(RenderShape::Invisible);
    p.occludes = Some(false);
    p.hardness = Some(hard);
    p.explosion_resistance = Some(tough);
    p.requires_tool = Some(false);
    p.sounds = Some(format!("minecraft:{sounds}"));
    p.push_reaction = Some(PushReaction::Popped);
}
/// The item's name. Languages without one get the English one.
fn named(block: &mut Block, name: &str) {
    let key = format!("block.tacz.{}", block.id);
    let text = [("translate".into(), Tag::String(key.as_str().into())), ("fallback".into(), Tag::String(name.into()))];
    block.components.push(("minecraft:item_name".to_owned(), Some(Tag::Compound(text.into()))));
}
fn boxed(b: [f64; 6]) -> [f64; 6] {
    b.map(|v| v / 16.0)
}
/// A box given for a thing that faces north, turned to each of `FACINGS`.
fn turned(b: [f64; 6]) -> [[f64; 6]; 4] {
    let [x0, y0, z0, x1, y1, z1] = boxed(b);
    [
        [1.0 - x1, y0, 1.0 - z1, 1.0 - x0, y1, 1.0 - z0],
        [z0, y0, 1.0 - x1, z1, y1, 1.0 - x0],
        [x0, y0, z0, x1, y1, z1],
        [1.0 - z1, y0, x0, 1.0 - z0, y1, x1],
    ]
}

/// The target, statue, pegboards and display case.
pub fn declare_props(event: &mut BlocksEvent<'_>) {
    let facing = || one_of(&FACINGS);

    let mut target = Block::new(BLOCK_TARGET, "minecraft:oak_planks").with_item(true);
    made(&mut target, 2.0, 3.0, "oak_planks");
    named(&mut target, "Shooting Target");
    let power: Vec<String> = (0..16).map(|n| n.to_string()).collect();
    for (key, values, default) in [
        ("facing", facing(), "north"),
        ("half", one_of(&["lower", "upper"]), "lower"),
        ("stand", BlockStateProperty::Boolean, "true"),
        ("power", BlockStateProperty::Enum { values: power }, "0"),
    ] {
        target.state_properties.insert(key.into(), values);
        target.default_state.insert(key.into(), default.into());
    }
    let mut shapes = BTreeMap::new();
    for (f, name) in FACINGS.iter().enumerate() {
        let turn = |b: [f64; 6]| turned(b)[f];
        shapes.insert(format!("{name},upper,true"), vec![turn([2.0, 0.0, 6.0, 14.0, 16.0, 10.0])]);
        let post = vec![turn([6.0, 0.0, 6.0, 10.0, 16.0, 10.0]), turn([2.0, 13.0, 6.0, 14.0, 16.0, 10.0])];
        shapes.insert(format!("{name},lower,true"), post);
        shapes.insert(format!("{name},lower,false"), vec![boxed([6.0, 0.0, 6.0, 10.0, 4.0, 10.0])]);
        shapes.insert(format!("{name},upper,false"), Vec::new());
    }
    let keys = ["facing", "half", "stand"].map(str::to_owned).to_vec();
    target.shapes = Some(BlockShapes { properties: keys, values: shapes, default: None });
    event.blocks.push(target);

    let mut statue = Block::new("statue", "minecraft:stone").with_item(true);
    made(&mut statue, 2.0, 3.0, "stone");
    named(&mut statue, "Statue");
    statue.state_properties.insert("facing".into(), facing());
    statue.state_properties.insert("part".into(), one_of(&["main", "other"]));
    statue.default_state.insert("facing".into(), "north".into());
    statue.default_state.insert("part".into(), "main".into());
    event.blocks.push(statue);

    for (id, name, glows) in
        [("gun_pegboard", "Gun Pegboard", false), ("glow_gun_pegboard", "Glowing Gun Pegboard", true)]
    {
        let mut board = Block::new(id, "minecraft:iron_block").with_item(true);
        made(&mut board, 5.0, 6.0, "iron_block");
        named(&mut board, name);
        board.properties.light = glows.then_some(10);
        for (key, values, default) in [
            ("facing", facing(), "north"),
            ("dyed", BlockStateProperty::Boolean, "false"),
            ("shape", one_of(&["straight", "corner_left", "corner_right"]), "straight"),
        ] {
            board.state_properties.insert(key.into(), values);
            board.default_state.insert(key.into(), default.into());
        }
        let plate = turned([0.0, 0.0, 13.0, 16.0, 16.0, 16.0]);
        let mut shapes = BTreeMap::new();
        for (f, name) in FACINGS.iter().enumerate() {
            shapes.insert(format!("{name},straight"), vec![plate[f]]);
            shapes.insert(format!("{name},corner_left"), vec![plate[f], plate[(f + 3) % 4]]);
            shapes.insert(format!("{name},corner_right"), vec![plate[f], plate[(f + 1) % 4]]);
        }
        let keys = vec!["facing".to_owned(), "shape".to_owned()];
        board.shapes = Some(BlockShapes { properties: keys, values: shapes, default: None });
        event.blocks.push(board);
    }

    let mut case = Block::new("gun_display_case", "minecraft:iron_block").with_item(true);
    made(&mut case, 0.5, 1200.0, "glass");
    named(&mut case, "Gun Display Case");
    case.state_properties.insert("facing".into(), facing());
    case.default_state.insert("facing".into(), "north".into());
    // `open` does nothing any more: the block's own model file still asks for it.
    for (key, default) in
        [("locked", "true"), ("left", "false"), ("right", "false"), ("up", "false"), ("down", "false"), ("open", "false")]
    {
        case.state_properties.insert(key.into(), BlockStateProperty::Boolean);
        case.default_state.insert(key.into(), default.into());
    }
    let (mut seen, mut solid) = (BTreeMap::new(), BTreeMap::new());
    for (f, name) in FACINGS.iter().enumerate() {
        let turn = |b: [f64; 6]| turned(b)[f];
        let back = turn([0.0, 0.0, 13.0, 16.0, 16.0, 16.0]);
        let whole = turn([0.0, 0.0, 4.0, 16.0, 16.0, 16.0]);
        seen.insert(format!("{name},true"), vec![whole]);
        solid.insert(format!("{name},true"), vec![whole]);
        // Open, only its back is there to click on, but its sides still stand in the way.
        seen.insert(format!("{name},false"), vec![back]);
        let sides = [
            [0.0, 0.0, 4.0, 1.0, 16.0, 16.0],
            [15.0, 0.0, 4.0, 16.0, 16.0, 16.0],
            [0.0, 0.0, 4.0, 16.0, 1.0, 16.0],
            [0.0, 15.0, 4.0, 16.0, 16.0, 16.0],
        ];
        solid.insert(format!("{name},false"), std::iter::once(back).chain(sides.map(turn)).collect());
    }
    let keys = || vec!["facing".to_owned(), "locked".to_owned()];
    case.shapes = Some(BlockShapes { properties: keys(), values: seen, default: None });
    case.collision_shapes = Some(BlockShapes { properties: keys(), values: solid, default: None });
    event.blocks.push(case);
}

/// The ammo storage blocks, drawn from the original's models like the benches.
pub fn declare_storages(event: &mut BlocksEvent<'_>) {
    for (id, _) in crate::storage::STORAGES {
        let mut block = Block::new(id.trim_start_matches("tacz:"), "minecraft:crafting_table").with_item(true);
        let facing = crate::workbench::FACINGS.iter().map(|s| (*s).to_owned()).collect();
        block.state_properties.insert("facing".into(), BlockStateProperty::Enum { values: facing });
        block.default_state.insert("facing".into(), "north".into());
        made(&mut block, 2.0, 2.0, "iron_block");
        event.blocks.push(block);
    }
}

/// Declares the core TaCZ items (`modern_kinetic_gun`, `ammo`, `attachment`).
pub fn declare_items(event: &mut ItemsEvent<'_>) {
    let mut gun = Item::default();
    gun.id = ITEM_MODERN_KINETIC_GUN.into();
    gun.template = "minecraft:stick".into();
    gun.max_stack_size = Some(1);
    event.items.push(gun);

    let mut ammo = Item::default();
    ammo.id = ITEM_AMMO.into();
    ammo.template = "minecraft:iron_nugget".into();
    ammo.max_stack_size = Some(64);
    event.items.push(ammo);

    let mut ammo_box = Item::default();
    ammo_box.id = "ammo_box".into();
    ammo_box.template = "minecraft:iron_ingot".into();
    ammo_box.max_stack_size = Some(1);
    event.items.push(ammo_box);

    let mut attachment = Item::default();
    attachment.id = ITEM_ATTACHMENT.into();
    attachment.template = "minecraft:iron_ingot".into();
    attachment.max_stack_size = Some(1);
    event.items.push(attachment);

    let mut minecart = Item::default();
    minecart.id = crate::props::ENTITY_TARGET_MINECART.into();
    minecart.template = "minecraft:minecart".into();
    minecart.max_stack_size = Some(1);
    let text = [
        ("translate".into(), Tag::String("item.tacz.target_minecart".into())),
        ("fallback".into(), Tag::String("Target Minecart".into())),
    ];
    minecart.components.push(("minecraft:item_name".to_owned(), Some(Tag::Compound(text.into()))));
    event.items.push(minecart);

    // Creative tab buttons: a tab icon is a bare item id, so each picture needs its own item.
    for (tab, ..) in TAB_ICONS {
        let mut icon = Item::default();
        icon.id = format!("icon_{tab}");
        icon.template = "minecraft:stick".into();
        icon.max_stack_size = Some(1);
        event.items.push(icon);
    }
}

/// Registers dynamic content in `Hooks::register`: `kinetic_bullet` general entity type.
pub fn register_content(registrar: &mut dyn Registrar) {
    if let Err(e) = registrar.declare_general_entity(
        ENTITY_KINETIC_BULLET,
        GeneralEntityCategory::Misc,
        KINETIC_BULLET_WIDTH,
        KINETIC_BULLET_HEIGHT,
        GeneralSavePolicy::NoSave,
        false,
        KINETIC_BULLET_TRACKING_CHUNKS,
        KINETIC_BULLET_UPDATE_INTERVAL,
        KINETIC_BULLET_PAYLOAD_VERSION,
        &[],
    ) {
        log::warn!("[tacz] kinetic_bullet entity registration refused: {e:?}");
    }
    if let Err(e) = registrar.declare_general_entity(
        crate::props::ENTITY_TARGET_MINECART,
        GeneralEntityCategory::Misc,
        0.75,
        2.4,
        GeneralSavePolicy::Save,
        true,
        KINETIC_BULLET_TRACKING_CHUNKS,
        KINETIC_BULLET_UPDATE_INTERVAL,
        1,
        &[],
    ) {
        log::warn!("[tacz] target_minecart entity registration refused: {e:?}");
    }
    registrar.request_entity_tick_each(ENTITY_KINETIC_BULLET_ID);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_blocks_have_unique_ids() {
        let mut blocks = Vec::new();
        let mut event = BlocksEvent { blocks: &mut blocks };
        declare_blocks(&mut event);
        declare_storages(&mut event);
        declare_props(&mut event);
        let mut seen = std::collections::HashSet::new();
        for b in &blocks {
            assert!(seen.insert(b.id.as_str()), "duplicate block id declared: {}", b.id);
        }
        // Every shape is of a state there is, and lies within its block.
        for b in &blocks {
            for shapes in [&b.shapes, &b.collision_shapes].into_iter().flatten() {
                for (states, boxes) in &shapes.values {
                    for (value, key) in states.split(',').zip(&shapes.properties) {
                        let known = match &b.state_properties[key] {
                            BlockStateProperty::Enum { values } => values.iter().any(|v| v == value),
                            BlockStateProperty::Boolean => matches!(value, "true" | "false"),
                        };
                        assert!(known, "{} {states}", b.id);
                    }
                    for [x0, y0, z0, x1, y1, z1] in boxes {
                        assert!(x0 < x1 && y0 < y1 && z0 < z1 && *x0 >= 0.0 && *z1 <= 1.0 && *x1 <= 1.0, "{} {states}", b.id);
                    }
                }
            }
        }
        assert!(seen.contains(BLOCK_TARGET));
        assert!(seen.contains("statue"));
        assert!(seen.contains("gun_pegboard"));
        assert!(seen.contains("glow_gun_pegboard"));
        assert!(seen.contains("gun_display_case"));
    }
}
