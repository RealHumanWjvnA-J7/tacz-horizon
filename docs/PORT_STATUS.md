# What works and what is missing

Measured on 2027-01-01 against TaCZ's source (`b971bad`) and its default gun pack, by checking what each of them uses.
"Tested" means automatic tests. None of it was tried in the running game by whoever wrote this.

## The re-port

The first port was written by hand around what TaCZ seems to do. It is being replaced, one system at a time, by a port
of TaCZ's own source.

| Stage | TaCZ's packages | |
|---|---|---|
| 1. Gun handling | `client.gameplay`, `client.input`, `entity.shooter`, their mixins | Done in 0.4.0 |
| 2. Gun data and attachments | `resource`, `api.item`, `item` | Done in 0.5.0 |
| 3. Bullets and damage | `entity`, `util`, `event.ammo` | Done in 0.6.0 |
| 4. Animation, first person, scopes | `api.client.animation`, `client.model`, `client.renderer` | |
| 5. Screens, HUD, sounds, options | `client.gui`, `client.sound`, `config` | |
| 6. Blocks, crafting, packs, commands, loot | `block`, `crafting`, `resource.network`, `command`, `loot` | |

Stage 1 differs from TaCZ on purpose in five places. A reload asked for up to 1.5 seconds too soon is kept, not dropped.
Only a pull of the trigger or a sprint that comes after a shell by shell reload began ends it. The client knows of its
own shots that the server's ammo count doesn't show yet, so it shows none that doesn't happen. A click shorter than a
tick fires. A bolt the server didn't take is asked for again.

Stage 2 differs from TaCZ in these places. A script's `modify_property` for `damage` is asked for each distance as the
shot goes, not as each bullet lands. An `extra_damage` with an empty `damage_adjust` counts as one without it, where TaCZ
fails. A script's `modify_cached_property` isn't called: TaCZ calls it and then drops its answer. An attachment keeps
the variant it is given, and a riser lifts the sight on it, but neither is drawn yet. That is part of stage 4.

Stage 3 differs from TaCZ in these places. For a player on the machine that runs the world, hitboxes aren't moved back by
five ticks: the game draws mobs there at most one tick behind. Pots, ice and chorus flowers break as glass does.
Bullets start at the eye and don't take on the shooter's own movement. Tracers are lines two pixels wide. Rockets
and grenades in flight have one colour for each face. The list of blocks that the interact key works on also has the
blocks the game has gained since (copper doors and chests, crafters).

## Tested with the real default pack

Point `TACZ_PACK_DIR` and `TACZ_REF_DIR` at a folder with the unpacked `tacz_default_gun` and run `cargo test --lib`.

- All 69 magazine-fed guns reload from empty and half full, take exactly the rounds they load, and fire until dry, by
  their own scripts where they have one.
- Every gun is played from the mouse button to the server and back, with up to 4 ticks of delay each way: it fires at
  its own rate, every shot shown is one the server fired, and it empties, reloads and fires again.
- Every gun, in each of its fire modes, bare, with each attachment it takes and with all slots full, has the damage,
  range, speed, spread, recoil, rate of fire, weight, sound and other numbers that TaCZ's formulas give for the pack's
  own files. The test works them out a second time, apart from the mod's code.
- Every riser takes the sights it is made for, everything that comes with a gun goes on it, and every gun's recipe makes
  it with the attachments it names.
- All 70 animation scripts take every input in every state of ammunition without an error.
- Every gun's place on the body is on the body.
- All the pack's third-person animations play in every stance and action, and every gun is in its owner's hands.

## Missing

| | |
|---|---|
| End crystals | Bullets go through them: the game doesn't list them among a level's entities for mods |
| Gun scripts | `getNbt` and `getEntityUtil`. The default pack uses neither |
| Loot | Packs' loot injectors (the default pack has one: a Taurus 943 in the bonus chest) |
| Servers | Sending gun packs, or links to them, to players who lack them |
| Controllers | Rumble by `controllable` |
| Options | Hold to crawl, laser fade, gun LOD distance, bullet hole life, target distances, reload on respawn, crawling without a gun, and others |
| Hotbar guns of other players | Their client alone knows what is in it. TaCZ has the same limit |
| Compatibility with Java mods | JEI, KubeJS, Cloth, Oculus and others: there is nothing to be compatible with |
