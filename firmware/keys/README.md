# The release keys

Releases are signed with one private key per chip: ECDSA P-256 for the classic ESP32, RSA-3072 for the ESP32-S3. Devices flashed from a release only accept updates signed with their chip's key. This folder holds only the public halves, `release_public.pem` (classic) and `release_public_esp32s3.pem` (S3), which are committed; until the maintainer adds both files, `release.sh` and `release.ps1` refuse to run. No eFuses are involved.

If you build your own firmware you don't need any of this: `build.sh` and `build.ps1` make your own keys (see [docs/esp32.md](../../docs/esp32.md#build-it-yourself)).

## Creating them (maintainer, once)

1. Install the flash tool, for its Python packages: `python -m pip install ./firmware/tools`.
2. Create the keys **outside the repository**. The build script does it when asked, with a first build of each chip:
   ```
   # Linux, macOS
   ./firmware/build.sh --key ~/.shedwatch/esp32-release-key.pem --generate-key
   ./firmware/build.sh --chip esp32s3 --key ~/.shedwatch/esp32s3-release-key.pem --generate-key
   # Windows
   powershell -ExecutionPolicy Bypass -File firmware\build.ps1 --key "$HOME\.shedwatch\esp32-release-key.pem" --generate-key
   powershell -ExecutionPolicy Bypass -File firmware\build.ps1 --chip esp32s3 --key "$HOME\.shedwatch\esp32s3-release-key.pem" --generate-key
   ```
   They are different files from `esp32-signing-key.pem` and `esp32s3-signing-key.pem`, the default keys for your own builds. The files aren't encrypted: anyone who gets a copy can sign firmware that every release device with that chip accepts.
3. Back both up now, to at least two places that aren't this computer and that only you can read, such as a password manager and an encrypted USB stick. Open one backup and compare the files with the originals.
4. Write the public halves into this folder. It refuses to replace an existing one:
   ```
   # Linux, macOS
   ./firmware/release.sh --write-public-key esp32 --key ~/.shedwatch/esp32-release-key.pem
   ./firmware/release.sh --write-public-key esp32s3 --key-esp32s3 ~/.shedwatch/esp32s3-release-key.pem
   # Windows
   powershell -ExecutionPolicy Bypass -File firmware\release.ps1 --write-public-key esp32 --key "$HOME\.shedwatch\esp32-release-key.pem"
   powershell -ExecutionPolicy Bypass -File firmware\release.ps1 --write-public-key esp32s3 --key-esp32s3 "$HOME\.shedwatch\esp32s3-release-key.pem"
   ```
5. Commit `release_public.pem` and `release_public_esp32s3.pem`, and nothing else. `.gitignore` ignores every other `.pem` file; check anyway that `git status` shows no private key.

**If a private key is lost**, release devices with that chip can't be updated over the network any more; each needs one USB flash with firmware signed by a new key. **If it leaks**, whoever has it, a device's token and access to its network can install firmware on it. Tell users, make a new key, and have them reflash over USB.

## Making a release

1. Set `firmware/version.txt`, commit, and tag that commit `v` + the version: `git tag v0.1.0`. The tree must be clean, with no untracked files, and no ignored files in `firmware` other than build and test outputs.
2. From the repository folder, run `./firmware/release.sh --key PATH --key-esp32s3 PATH` or, on Windows, `powershell -ExecutionPolicy Bypass -File firmware\release.ps1 --key PATH --key-esp32s3 PATH`. It deletes `build`, `dist`, `build-esp32s3`, `dist-esp32s3` and `dist-release` in `firmware`, builds both chips from scratch and checks the results: tag and version, keys, signatures, and the same checks the flash tool makes. If either chip fails, no ZIP is written.
3. Two ZIPs are written to `firmware/dist-release`, `shedwatch-esp32-<version>.zip` and `shedwatch-esp32s3-<version>.zip`, each with the seven files from its chip's folder. Flash a board of each chip from them, following [docs/esp32.md](../../docs/esp32.md).
4. Push the tag, then run the printed `gh release create` command from inside the repository (`gh` finds the GitHub project from there). It uploads both ZIPs, and also `NOTICE` and `THIRD-PARTY-LICENSES.txt`, which the licences of the code inside the firmware require.

## When ESP-IDF or the code linked in changes

`THIRD-PARTY-LICENSES.txt` is made by `third_party_licenses.py`, which reads the link maps of a Docker build of each chip and the licence files in the same image. It covers both chips in one file. After building both, from the repository folder:

```
docker run --rm --network none -v "${PWD}/firmware:/firmware" -w /firmware espressif/idf:v5.5.1 python third_party_licenses.py
```

Use the new version's image if ESP-IDF changed. The script stops if it meets an archive it doesn't know; check that archive's licence, add it to the script, and update `NOTICE`, which is written by hand. Look through the changes before committing them.
