# What works and what is missing

Measured on 2026-12-31 against TaCZ's source (`b971bad`) and its default gun pack, by checking what each of them uses.
"Tested" means automatic tests. None of it was tried in the running game by whoever wrote this.

## Tested with the real default pack

Point `TACZ_PACK_DIR` and `TACZ_REF_DIR` at a folder with the unpacked `tacz_default_gun` and run `cargo test --lib`.

- All 69 magazine-fed guns reload from empty and half full, take exactly the rounds they load, and fire until dry, by
  their own scripts where they have one.
- All 70 animation scripts take every input in every state of ammunition without an error.
- Every gun's place on the body is on the body.

## Missing

| | |
|---|---|
| Third-person animation sets | `third_person_animation` and `player_animator_3rd`: the port has three poses of its own (hold, aim, reload) |
| Interaction hints | The "press to interact" overlay and its block and entity lists |
| Gun scripts | `calcSpread`, `unload_ammo`, `modifyProperty` hooks, `getNbt` and `getEntityUtil`. The default pack uses none |
| Loot | Packs' loot injectors (the default pack has one: a Taurus 943 in the bonus chest) |
| Servers | Sending gun packs, or links to them, to players who lack them |
| Controllers | Rumble by `controllable` |
| Options | Hold to crawl, laser fade, gun LOD distance, bullet hole life, target distances, reload on respawn, crawling without a gun, and others |
| Hotbar guns of other players | Their client alone knows what is in it. TaCZ has the same limit |
| Compatibility with Java mods | JEI, KubeJS, Cloth, Oculus and others: there is nothing to be compatible with |
