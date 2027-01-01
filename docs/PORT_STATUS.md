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
| 4. Animation, first person, scopes | `api.client.animation`, `client.model`, `client.renderer` | Done in 0.7.0 |
| 5. Screens, HUD, sounds, options | `client.gui`, `client.sound`, `config` | Done in 0.7.0, the last options in 0.9.0 |
| 6. Blocks, crafting, packs, commands, loot | `block`, `crafting`, `resource.network`, `command`, `loot` | Done in 0.8.0, the rest in 0.9.0 |

Stage 1 differs from TaCZ on purpose in five places. A reload asked for up to 1.5 seconds too soon is kept, not dropped.
Only a pull of the trigger or a sprint that comes after a shell by shell reload began ends it. The client knows of its
own shots that the server's ammo count doesn't show yet, so it shows none that doesn't happen. A click shorter than a
tick fires. A bolt the server didn't take is asked for again.

Stage 2 differs from TaCZ in these places. A script's `modify_property` for `damage` is asked for each distance as the
shot goes, not as each bullet lands. An `extra_damage` with an empty `damage_adjust` counts as one without it, where TaCZ
fails. A script's `modify_cached_property` isn't called: TaCZ calls it and then drops its answer.

Stage 3 differs from TaCZ in these places. For a player on the machine that runs the world, hitboxes aren't moved back by
five ticks: the game draws mobs there at most one tick behind. Pots, ice and chorus flowers break as glass does.
Bullets start at the eye and don't take on the shooter's own movement. Tracers are lines two pixels wide. Rockets
and grenades in flight have one colour for each face. The list of blocks that the interact key works on also has the
blocks the game has gained since (copper doors and chests, crafters).

Stage 4 differs from TaCZ in these places. A clip that is broken off while it blends in goes on from where every bone is;
TaCZ forgets the bones only one of the clips moves, and they jump. A shot ends an inspection that has just begun. What
steadies an aimed gun is worked out along the gun's own axes and not the view's. What a scope magnifies is drawn into
its lens on the graphics card, with Horizon's own means, from the hip too (**Scope picture without aiming** in the options).
That draws the world a second time for as long as a gun with such a scope is in the hand; the lens is small then, and so is
what is drawn.

Stage 5 differs from TaCZ in these places. The crawl key switches lying down on and off unless "Hold To Crawl" is on,
which it is in TaCZ. Numbers, glass, pots and the like that TaCZ lets a server list block by block are fixed or tags.

Stage 6 differs from TaCZ in these places. What hangs on a wall is drawn once and kept until it changes, so there is no
see-through preview of what you are about to hang; the yellow outline shows where it goes. The target minecart runs on
rails by a simpler rule of this port's own, and nothing can ride in it. Packs write their
advancements for 1.20.1, so this port watches for what they ask and grants them itself. They show ordinary items as
pictures, and this port's own words where a language has none. Workbench clicks are taken only with a fitting workbench
within six blocks.

What 0.9.0 added differs from TaCZ in these places. Guns are drawn with the pack's simpler models from 16 blocks on, where
TaCZ does so at any distance; 0 in "Detailed guns up to" is TaCZ's way. Guns on walls and on the ground keep the full
ones, and so do attachments. A named target shows the skin of a player who is in the world, and a plain one for anyone else:
the game gives mods no skins of others. Looting and other enchantments don't raise a chance in a pack's loot. Scripts'
`hurt` always does plain damage. Head boxes are an option and not tied to F3+B.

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
- Reloads of the guns are drawn to pictures by a small renderer of the tests' own and looked at.
- All 70 animation scripts take every input in every state of ammunition without an error.
- Every gun's place on the body is on the body.
- All the pack's third-person animations play in every stance and action, and every gun is in its owner's hands.

## Missing

| | |
|---|---|
| Controllers | Rumble, which TaCZ has through the mod `controllable`: the game gives mods no way to do it |
| TaCZ's own painting | Its picture isn't among the files this port was given. Recipes that make other items work |
| Servers | Models, pictures and sounds of packs a player lacks: only the guns' numbers are sent, as in TaCZ |
| Hotbar guns of other players | Their client alone knows what is in it. TaCZ has the same limit |
| Compatibility with Java mods | JEI, KubeJS, Cloth, Oculus and others: there is nothing to be compatible with |
