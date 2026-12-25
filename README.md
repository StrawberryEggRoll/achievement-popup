# Achievement Pop-up for PengVIn

I have been notified Meritline supports PengVIn now https://github.com/TN-1/Meritline/releases

A native [PengVIn](https://app.radicle.xyz/nodes/seed.radicle.garden/rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b) mod for the steely wheely automobiley (the car game).

- **Animated Xbox-style achievement pop-up** with the Xbox unlock sound, drawn inside the game whenever you unlock an achievement. Rare version with its own sound for 40G and up.
- **Real names, descriptions and icons** for all 54 achievements, so PengVIn's own pop-up and launcher show them too.
- **In-game achievements list**: every achievement with its icon, description, gamerscore, unlock date or progress, sorted like Steam (closest to done first, hidden ones last).
- **Achievements row in the game's pause menu** (with VISE installed) that opens the list without leaving the pause menu.
- Uses the game's own achievement unlocks through PengVIn. **No Xbox account, API key or internet connection needed.**

Only one pop-up ever plays per unlock: with PengVIn's own pop-up on, the mod stays silent and only supplies the names, descriptions and icons. A window in the game offers to switch PengVIn's off (it changes only that one line of `config.toml` and keeps a backup).

## Screenshots

| Pop-up | Rare pop-up (40G+) |
|---|---|
| ![Achievement pop-up](docs/popup.jpg) | ![Rare achievement pop-up](docs/rare-popup.jpg) |

| Pause menu row (with VISE) | Opened from the pause menu |
|---|---|
| ![Achievements in the pause menu](docs/pause-menu.jpg) | ![Achievements list opened from the pause menu](docs/pause-menu-list.jpg) |

![Achievements list](docs/achievements-list.jpg)

## Download

What's new: see [CHANGELOG.md](CHANGELOG.md).


Get `achievement-popup-<version>.zip` from [Releases](../../releases). The zip has everything (library, animation frames, sounds, icons); this repository holds the source.

## Requirements

- PengVIn **stable 0.3.1 (2aba0df)** or newer, or unstable 00ca019 or newer. Tested on unstable 7202b57.
- Optional: **VISE** (0.9.1 or newer, from PengVIn's mod browser) for the Achievements row in the pause menu.
- Linux x86_64
- About 130 MB of disk space

## Install

1. Close the game.
2. Extract the zip into `~/.local/share/PengVIn/mods/`. Make the `mods` folder if it's missing.
3. Check that `~/.local/share/PengVIn/mods/achievement-popup/mod.toml` exists.
4. Start the game as usual.
5. A few seconds after you load in, a window asks about PengVIn's own pop-up:
   - **Turn off PengVIn's pop-up**: use this mod's animated pop-up (applies from the next start).
   - **Dismiss**: keep PengVIn's own pop-up (it still shows the real names and icons).

## Achievements list

| | |
|---|---|
| Keyboard | **Shift + Esc** |
| Controller | hold **Start**, then press **Select** |
| Pause menu | **Achievements** (needs VISE) |
| Mods page | Pause → PengVIn → Mods → Achievement Pop-up → **Show achievements** |

Scroll with Up/Down, page with LB/RB or Page Up/Down, close with B or Esc (opened from the pause menu, that takes you back to the pause menu). Both shortcuts can be rebound in Pause → PengVIn → Mods.

## Settings

Pause → PengVIn → Mods → Achievement Pop-up: **Show achievements**, **Sound volume**, **Test pop-up**, **Check PengVIn's pop-up setting**.

## Uninstall

Delete the `achievement-popup` folder. To get PengVIn's pop-up back, set `achievement_popups = true` under `[title]` in `~/.config/PengVIn/config.toml` (or restore `config.toml.bak-achievement-popup`).

## Building

```sh
cargo build --release   # target/release/libachievement_popup.so
cargo test --release
```

`vendor/pengvin-mod` is a copy of PengVIn's mod library (ABI v1). For a package, put the library next to `mod.toml` and add `frames/`, `sounds/` and `icons/` (see the release zip for the layout).

## Credits and license

- Animation, sounds and icons: [Meritline](https://github.com/iamdopamine/Meritline) by iamdopamine (MIT). The pop-up frames were rendered from Meritline's Xbox notification.
- Xbox and the Xbox achievement design and sounds belong to Microsoft. Not affiliated with Microsoft, the game's makers or PengVIn.
- Code: GPL-3.0-or-later (see `LICENSE`), because it includes PengVIn's mod library.
