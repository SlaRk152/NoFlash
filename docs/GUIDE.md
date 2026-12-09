# NoFlash guide

NoFlash starts a Linux installer from your Windows disk, so you do not need a USB stick. It makes room on C:, creates a small FAT32 partition, unpacks the ISO there and asks the firmware to boot it once.

The sections below describe Windows. NoFlash also runs on Linux; the differences are in [On Linux](#on-linux).

## Requirements

- **UEFI mode.** Windows must start in UEFI mode, not legacy/CSM. Check in `msinfo32` ("BIOS Mode: UEFI").
- **GPT disk.** The system disk must use GPT. MBR disks are not supported.
- **BitLocker off.** Suspend or turn off BitLocker (or "Device encryption") on C: before you start. Shrinking an encrypted drive is not safe.
- **Free space.** Enough free space on C: for the ISO contents (NoFlash shows the exact size on the Review screen).
- **Administrator rights.** Run NoFlash with "Run as administrator"; changing partitions and firmware entries needs it.
- **Secure Boot.** Most mainstream distributions (Ubuntu, Fedora, Mint, Debian, ...) start with Secure Boot on. Some, such as Arch and Omarchy, may need Secure Boot turned off in the firmware settings. Turn it back on after installing if your new system supports it.

## Step by step

1. **Source.** Pick an ISO you already have, or open "Or download a Linux distribution", choose a category and press Download. Downloads are checked against the official checksum and signature.
2. **Check.** NoFlash tests UEFI, GPT, BitLocker, free space and permissions. Fix anything marked as a problem and run the check again.
3. **Review.** Read the plan and the warnings. Tick the confirmation and press Start.
4. **Install.** NoFlash shrinks C:, creates the partition, copies the ISO contents and adds a one-time boot entry. You can cancel; NoFlash undoes what it started.
5. **Done.** Save your work and restart. The installer starts once. Install Linux onto a disk or partition of your own, not onto the NOFLASH partition. Afterwards Windows is the default again.

Dry-run mode (shown in the header) only walks through the steps and changes nothing.

## What NoFlash changes

- Shrinks the Windows system drive (C:) by the size shown on the Review screen.
- Creates a FAT32 partition labelled after the distribution (the "NOFLASH" partition) in the freed space.
- Copies the ISO contents onto that partition.
- Adds one UEFI boot entry and sets it as the boot target for the next restart only (`BootNext`).
- Saves a copy of your firmware boot menu first, so dropped entries can be restored.

Your Windows files are not modified.

## Cleanup

When the installation is finished (or you changed your mind), open **Clean up**:

1. NoFlash removes its boot entry.
2. NoFlash deletes the NOFLASH partition.
3. In Windows **Disk Management**, right-click C: and choose **Extend Volume** to take the space back.

Clean up needs the information from the install of the same session. If you restarted NoFlash since, remove the NOFLASH partition in Disk Management and the entry in the firmware settings by hand.

## Boot entry warning

Some firmware reorders or drops other boot entries when a new one is added. This really happened on an Acer Predator: an existing Omarchy (Limine) entry vanished after the install.

- NoFlash saves the boot menu before it changes anything.
- On start-up and on the Clean up screen it compares the menu with the saved copy. Missing entries are listed, and **Restore boot entries** writes them back (after you confirm).
- If other Linux systems are installed, make a backup anyway: note down your boot entries and keep the installer media or a recovery plan for the other systems.
- Restoring needs administrator rights.

## On Linux

The steps are the same. What differs:

- **Where the room comes from.** First, unallocated space on the disk that holds `/`: nothing is shrunk. If there is not enough, and `/` is **btrfs** directly on a GPT partition (Fedora, openSUSE and others by default), NoFlash shrinks btrfs while it runs and puts the partition right after it. An **ext4 or XFS** root, or a root on LUKS encryption or LVM, cannot be shrunk while Linux runs from it. Then NoFlash says how much unallocated space it needs; make that room first (for example with GParted from a live session) or pick a smaller image.
- **Root rights** instead of administrator rights. Press "Restart with root rights" (it uses `pkexec`), or start NoFlash with `sudo noflash --real`.
- **No BitLocker step.**
- **Tools.** NoFlash uses util-linux (`sfdisk`, `partx`, `resizepart`, `lsblk`, `findmnt`), `mkfs.vfat` from dosfstools and, for btrfs, `btrfs` from btrfs-progs. The check tells you which package is missing.
- **Clean up.** NoFlash removes its boot entry and partition. If it shrank btrfs for that partition (the partition is named "NoFlash+root" in the partition table), it grows `/` back by itself. Space that was unallocated before stays unallocated.
- **Firmware settings from Linux:** `systemctl reboot --firmware-setup`.
- The boot menu backup is kept in `/var/lib/noflash/boot-menu-backup.txt`.

## Troubleshooting

- **The PC boots straight into Windows.** Open the one-time boot menu at power-on (often F12, F11, Esc or F8) and choose the NoFlash entry. Check that Secure Boot is off if the distribution needs it. Some firmware ignores one-time boot requests; try again, or pick the entry in the firmware settings.
- **"Needs administrator rights".** Close NoFlash and start it again with "Run as administrator".
- **Secure Boot error or black screen at start.** Turn Secure Boot off in the firmware settings, then retry.
- **BitLocker message.** Suspend BitLocker in Windows (Settings > Privacy & security > Device encryption, or `manage-bde -protectors -disable C:`), then run the check again.
- **A boot entry of another system is missing.** Open Clean up and use Restore boot entries. If that fails, re-create the entry from the other system (for example by reinstalling its boot loader).
- **NixOS starts but stops at "waiting for /dev/disk/by-label/nixos-...".** The NixOS image finds itself by its volume label, which is written inside the image, and that label is too long for FAT32. NixOS images cannot start from a NoFlash partition yet; use a USB stick for NixOS.
- **The installer did not appear.** Restart once more; the entry is used once. If it is gone, run NoFlash again.
