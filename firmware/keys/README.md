# The release key

Releases are signed with one private key. Devices flashed from a release only accept updates signed with it. This folder holds only its public half, `release_public.pem`, which is committed; until the maintainer adds that file there is no release key, and `release.sh` and `release.ps1` refuse to run.

If you build your own firmware you don't need any of this: `build.sh` and `build.ps1` make your own key (see [docs/esp32.md](../../docs/esp32.md#build-it-yourself)).

## Creating it (maintainer, once)

1. Install the flash tool, for its Python packages: `python -m pip install ./firmware/tools`.
2. Create the key **outside the repository**. The build script does it when asked, with a first build:
   ```
   # Linux, macOS
   ./firmware/build.sh --key ~/.shedwatch/esp32-release-key.pem --generate-key
   # Windows
   .\firmware\build.ps1 --key "$HOME\.shedwatch\esp32-release-key.pem" --generate-key
   ```
   It is a different file from `esp32-signing-key.pem`, the default key for your own builds. The file isn't encrypted: anyone who gets a copy can sign firmware that every release device accepts.
3. Back it up now, to at least two places that aren't this computer and that only you can read, such as a password manager and an encrypted USB stick. Open one backup and compare it with the original.
4. Write the public half into this folder. It refuses to replace an existing one:
   ```
   ./firmware/release.sh --key ~/.shedwatch/esp32-release-key.pem --write-public-key
   .\firmware\release.ps1 --key "$HOME\.shedwatch\esp32-release-key.pem" --write-public-key
   ```
5. Commit `release_public.pem` and nothing else. `.gitignore` ignores every other `.pem` file; check anyway that `git status` shows no private key.

**If the private key is lost**, release devices can't be updated over the network any more; each needs one USB flash with firmware signed by a new key. **If it leaks**, whoever has it, a device's token and access to its network can install firmware on it. Tell users, make a new key, and have them reflash over USB.

## Making a release

1. Set `firmware/version.txt`, commit, and tag that commit `v` + the version: `git tag v0.1.0`. The tree must be clean, with no untracked files.
2. Run `release.sh --key PATH` or `release.ps1 --key PATH`. It deletes `firmware/build`, `dist` and `dist-release`, builds from scratch and checks the result: tag and version, key, signature, and the same checks the flash tool makes.
3. The ZIP is written to `firmware/dist-release`, with the five files from `dist`. Flash a board from it, following [docs/esp32.md](../../docs/esp32.md).
4. Push the tag, then run the printed `gh release create` command. It also uploads `NOTICE` and `THIRD-PARTY-LICENSES.txt`, which the licences of the code inside the firmware require. Regenerate that list when ESP-IDF or the components used change.
