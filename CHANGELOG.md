# Changelog

## 1.3.0 (2026-12-22)

### Added
- **Achievements in the pause menu.** A new **Achievements** row in the game's own pause menu (below PengVIn) opens the achievements list right there. B or Esc closes the list and puts you back on the row, still paused. Works with controller, keyboard and mouse.
- The row comes from VISE (by letilav0), which PengVIn's mod browser offers. Without VISE everything else works as before: the list still opens with Shift + Esc, hold Start then Select, or the Mods page button.

### Changed
- Requires PengVIn stable 0.3.1 (2aba0df) or newer, or unstable 00ca019 or newer. Tested on unstable 7202b57 with VISE 0.9.1.

## 1.2.0 (2026-12-20)

### Changed
- **Achievements list sorted like Steam.** Achievements you're closest to finishing come first (highest progress at the top), then unlocked ones (newest first), then the remaining locked ones. Hidden achievements always stay at the bottom until unlocked, even if they have progress, so nothing gets spoiled.

## 1.1.0 (2026-12-17)

### Added
- **In-game achievements list.** Every achievement with its icon, name, description, gamerscore and unlock date, or a progress bar if it's still locked. Hidden achievements stay hidden until unlocked. Same order as PengVIn's launcher, with a header showing how many you've unlocked and your total gamerscore.
- Opens with **Shift + Esc** on a keyboard, or **hold Start, then press Select** on a controller. Both can be rebound in Pause → PengVIn → Mods.
- **Show achievements** button in the mod's settings (Pause → PengVIn → Mods → Achievement Pop-up).
- Scrolling with Up/Down (D-pad or stick), paging with LB/RB or Page Up/Down, and the mouse wheel. Close with B, Esc or the same shortcut. The game doesn't receive any input while the list is open.

## 1.0.0 (2026-12-17)

First release.

- **Animated Xbox-style achievement pop-up** drawn inside the game whenever you unlock an achievement, with the Xbox unlock sound played through the game's own audio.
- **Rare variant** with its own animation and sound for achievements worth 40G or more.
- **Real names, descriptions and icons** for all 54 achievements. They are given to PengVIn too, so its own pop-up and launcher show them instead of placeholders. A real catalog and icons you already have are left alone.
- **Only one pop-up per unlock.** With PengVIn's own pop-up on, this mod stays silent and only supplies the names and icons. With it off, you get the animated pop-up.
- **Setup window** a few seconds after you load in: "Turn off PengVIn's pop-up" changes only that one line of PengVIn's `config.toml` (a backup is kept, every other setting is checked to be unchanged), or "Dismiss" to keep PengVIn's. Works with controller, keyboard and mouse.
- **Settings** in Pause → PengVIn → Mods → Achievement Pop-up: sound volume, a test pop-up button (a different achievement on each press) and a button to show the setup window again.
- Several unlocks at once play one after another. Unlocks that happen on PengVIn's start screen play once you're in the world.
- Works entirely offline from the game's own achievement unlocks through PengVIn. No Xbox account, API key or internet connection needed.
