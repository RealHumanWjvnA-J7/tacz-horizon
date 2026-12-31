# What works and what is missing

Measured on 2026-12-31 against TaCZ's source (`b971bad`) and its default gun pack, by checking what each of them uses.
"Tested" means automatic tests. None of it was tried in the running game by whoever wrote this.

## The re-port

The first port was written by hand around what TaCZ seems to do. It is being replaced, one system at a time, by a port
of TaCZ's own source.

| Stage | TaCZ's packages | |
|---|---|---|
| 1. Gun handling | `client.gameplay`, `client.input`, `entity.shooter`, their mixins | Done in 0.4.0 |
| 2. Gun data and attachments | `resource`, `api.item`, `item` | |
| 3. Bullets and damage | `entity`, `util`, `event.ammo` | |
| 4. Animation, first person, scopes | `api.client.animation`, `client.model`, `client.renderer` | |
| 5. Screens, HUD, sounds, options | `client.gui`, `client.sound`, `config` | |
| 6. Blocks, crafting, packs, commands, loot | `block`, `crafting`, `resource.network`, `command`, `loot` | |

Stage 1 differs from TaCZ on purpose in five places. A reload asked for up to 1.5 seconds too soon is kept, not dropped.
Only a pull of the trigger or a sprint that comes after a shell by shell reload began ends it. The client knows of its
own shots that the server's ammo count doesn't show yet, so it shows none that doesn't happen. A click shorter than a
tick fires. A bolt the server didn't take is asked for again.

## Tested with the real default pack

Point `TACZ_PACK_DIR` and `TACZ_REF_DIR` at a folder with the unpacked `tacz_default_gun` and run `cargo test --lib`.

- All 69 magazine-fed guns reload from empty and half full, take exactly the rounds they load, and fire until dry, by
  their own scripts where they have one.
- Every gun is played from the mouse button to the server and back, with up to 4 ticks of delay each way: it fires at
  its own rate, every shot shown is one the server fired, and it empties, reloads and fires again.
- All 70 animation scripts take every input in every state of ammunition without an error.
- Every gun's place on the body is on the body.
- All the pack's third-person animations play in every stance and action, and every gun is in its owner's hands.

## Missing

| | |
|---|---|
| Interaction hints | The "press to interact" overlay and its block and entity lists |
| Gun scripts | `calcSpread`, `unload_ammo`, `modifyProperty` hooks, `getNbt` and `getEntityUtil`. The default pack uses none |
| Loot | Packs' loot injectors (the default pack has one: a Taurus 943 in the bonus chest) |
| Servers | Sending gun packs, or links to them, to players who lack them |
| Controllers | Rumble by `controllable` |
| Options | Hold to crawl, laser fade, gun LOD distance, bullet hole life, target distances, reload on respawn, crawling without a gun, and others |
| Hotbar guns of other players | Their client alone knows what is in it. TaCZ has the same limit |
| Compatibility with Java mods | JEI, KubeJS, Cloth, Oculus and others: there is nothing to be compatible with |
