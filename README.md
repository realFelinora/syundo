# syundo

Undo for pacman. An update broke something? Go back to exactly the packages you had before it.

```
$ sudo syundo
  1  2026-12-22 20:24  78 changed, 2 installed  [pacman -Syu]
  2  2026-12-20 18:02  1 installed: btop  [pacman -S btop]
Undo which one? Everything above it is undone too. (number, empty: quit) 1

  linux  7.3.9.arch1-1 -> 7.3.6.arch1-2
  openssl  4.1.1-1 -> 3.6.5-1
  ...
  openssl-3  3.5.10-1 will be removed
80 packages

Rehearsal on a throwaway copy:
  checking how the system is now
  swapping 80 packages
  checking the result
  the rehearsal worked

Undo for real now? [y/N]
```

DNF and APT can do this out of the box. pacman can't, and doing it by hand is hard exactly when you need it: `pacman -U` with 80 old files refuses to work as soon as an update also added or replaced packages.

You don't have to set anything up beforehand. It reads `/var/log/pacman.log`, so it can also undo updates from before you installed it, and it works on any filesystem.

## How it stays safe

- **Rehearsal first.** The whole undo runs on a copy-on-write view of your system (overlayfs, cut off from your disks and network), including the initramfs and DKMS builds. If the kernel image can't be built or a basic program no longer starts, syundo stops there and your real system was never touched. Smaller problems, like a program that would miss a library, are shown before it asks you.
- **No surprise half downgrades.** The old packages come from your pacman cache, then the yay/paru cache, then the [Arch Linux Archive](https://archive.archlinux.org) (signatures are checked). If one can't be found, nothing happens and syundo tells you which. If you want, `--keep-missing` leaves just those at their current version; the rehearsal then checks that they still fit.
- **Survives being cut off.** While glibc and friends are being swapped, pacman itself often can't start. So syundo runs a private copy of pacman with its own libraries. After a power cut or crash, this finishes the job:

  ```
  /var/lib/syundo/work/kit/syundo --resume
  ```

  If the system doesn't boot, mount it from the Arch USB stick and run the same command with `chroot`:

  ```
  mount /dev/YOUR_ROOT /mnt                # and /mnt/boot, if it is separate
  for d in proc sys dev; do mount --rbind /$d /mnt/$d; done
  chroot /mnt /var/lib/syundo/work/kit/syundo --resume
  ```

You can undo an undo, too. It's just another transaction in the list.

## What has been tested

In a virtual machine with a real UEFI boot, undoing 80 packages (kernel, glibc, systemd, OpenSSL 4 back to 3) and rebooting afterwards:

- ext4, and btrfs with separate subvolumes for `/var` and the package cache; `/boot` on its own FAT partition
- pulling the plug during the rehearsal, in the middle of the packages, and at the end of the undo. After one of those the system could not boot at all anymore; `--resume` from outside brought back every package
- packages missing from the cache, fetched from the archive with signature check

- systemd-boot, and GRUB with a hook that rebuilds its menu. That hook can't work in the rehearsal (there is no real disk), so syundo mentions it and asks you; in the real undo it ran fine
- a DKMS module, rebuilt for the old kernel and loaded after the reboot

The initramfs was built with mkinitcpio. On my own desktop (1800 packages, NVIDIA driver through DKMS) I have only run the rehearsal so far: 356 packages including the kernel, and the driver was built for the old kernel without errors. dracut and ZFS have not been tested yet. If you use one of those, start with `sudo syundo -n 1`, and please open an issue if something looks off.

## Usage

```
sudo syundo            # choose from the last transactions
sudo syundo 1          # undo the last one (2: the last two, ...)
sudo syundo -n 1       # only rehearse, change nothing
sudo syundo -k 1       # leave packages whose old version can't be found
sudo syundo --resume   # finish an undo that was cut off
syundo --list          # show the last transactions
```

Messages are in English or Turkish, depending on your system language.

After an undo, don't install anything until you do a full `pacman -Syu` again (Arch doesn't support partial upgrades). If one package is the problem, put it in `IgnorePkg` until it's fixed.

## What it doesn't do

- It doesn't touch `/home` or program data. If a program converted its data to a newer format (PostgreSQL, for example), the old version may not read it.
- Settings files you edited are kept; you get `.pacnew`/`.pacsave` files like with any pacman run.
- It can't repair an update that was itself cut off halfway. It notices and stops.
- AUR packages can only go back if yay or paru still has the old build. Otherwise use `--keep-missing`.
- If pacman doesn't start at all anymore, syundo can't start an undo either.

## Install

```
git clone https://github.com/realFelinora/syundo
cd syundo
makepkg -si
```

The binary is static on purpose, so it still runs when the libraries on your disk don't.

## License

MIT
