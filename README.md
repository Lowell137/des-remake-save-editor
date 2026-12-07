# Demon's Souls Remake Save Editor

A save editor for the PS5 remake of Demon's Souls. It edits decrypted `USR-DATA` saves,
like the ones the KytyPS5 emulator writes, and ships as a single Windows exe with nothing to install.

![Character tab](docs/screenshots/character.png)

## Download

Get `DeSRemakeSaveEditor.exe` from the [Releases](../../releases) page and double-click it.
It runs on 64-bit Windows 10 and 11.

The exe isn't signed, so SmartScreen may warn you the first time. Click "More info", then "Run anyway".

## How to use it

1. Close the game or the emulator first. A running game can overwrite the save while you edit it.
2. Click Open save and pick the `USR-DATA` file. Next time you start the editor it opens that file again.
3. Make your changes. Nothing is written until you click Save.
4. Click Save. The previous file stays next to it as `USR-DATA.bak`.

It can't decrypt or re-encrypt saves copied off a real PS5, so the save has to be decrypted already.

## What you can edit

| Tab | What it does |
| --- | --- |
| Character | Name, class, gender, souls, the eight attributes, HP / MP / stamina |
| Inventory | Filter and search your items, change quantity, durability and upgrade level, delete items (Ctrl/Shift-click selects several). Equipped items carry an E badge |
| Storage | The same for the storage box (quantity up to 1023) |
| Add Items | Add items to the inventory or the storage box, pick upgrade levels, add several at once, learn or forget spells and miracles |
| Tendency | Character and world tendency |

Saving also updates the file size field and the checksum.

![Inventory](docs/screenshots/inventory.png)
![Add Items](docs/screenshots/add-items.png)

## Things to know

- A weapon or armor piece you don't own yet needs a durability value when you add it, or it arrives broken (durability 0). If you already own a copy, the editor copies its durability.
- Nobody has confirmed yet which world number in the Tendency tab is which world. Change one a little and check in the game.
- Equipped items can't be deleted. Unequip them in the game first. Changing the level of an equipped weapon is fine: the copy of its id in the equipment slot is updated too.
- Try your edits on a character you don't mind losing before you touch your main save.

## Build from source

You need Rust 1.95 or newer.

```
cd rust/app
cargo build --release
```

The exe lands in `rust/app/target/release/des-save-editor.exe`. Icons, item tables and images are compiled into it, so it runs on its own.

## Credits and license

Apache License 2.0, see `LICENSE`.

- The save format code is a port of [alfizari's Python editor](https://github.com/alfizari/Demons-Souls-Remake-Save-Editor-PS5), which credits [Wulf2k / DeS-SaveEdit](https://github.com/Wulf2k/DeS-SaveEdit) for the item IDs.
- The item catalog and icons come from [sekhnat/des-save-editor](https://github.com/sekhnat/des-save-editor) (MIT).
- Built with [Slint](https://slint.dev).

`THIRD-PARTY.md` has the full notices.

This is an unofficial fan tool. Demon's Souls belongs to Sony Interactive Entertainment,
Bluepoint Games and FromSoftware, who have nothing to do with this project.
