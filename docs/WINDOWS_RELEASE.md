# Windows package and updates

For education, research, and software development. Not for clinical use.

## State

Published versions are on the [Releases page](https://github.com/teo46ai/LeanDicom/releases).
`tools/windows_release.py publish` refuses while a condition is open.

**Known gap:** the package has not been tested on a freshly installed Windows. In its place
`tools/windows_package_test.ps1` runs the finished package from a new folder, with new settings and a
PATH without development tools, and lists where every loaded DLL came from. The workflow *Windows
package* does the same on a GitHub runner after taking the Visual C++ runtime out of its Windows
folder; there the program starts with the packaged `vcruntime140.dll` and does not start without it.
A runner is still a prepared Windows Server without a real graphics adapter.

## What is in a release

| File | Purpose |
|---|---|
| `LeanDicom-vX.Y.Z-windows-x86_64.zip` | the program, its notices and the Visual C++ runtime file |
| `LeanDicom-vX.Y.Z-windows-x86_64.update.txt` | list of the package and of every file in it, with sizes and SHA-256 |
| `LeanDicom-vX.Y.Z-windows-x86_64.update.txt.sig` | signature over that list |
| `SHA256SUMS.txt` | checksums of the three files above |

The program is built with the default features. `vcruntime140.dll` comes unmodified from the
redistributable folder of Visual Studio; the build stops if Microsoft's signature on it is not valid.

There is no Authenticode certificate, so Windows may warn at the first start. The signature of the
list is something else: it is ECDSA with P-256 and SHA-256, checked by an installed LeanDicom with
the public key in `crates/lean-update/src/update_keys.txt`.

## How an update works

1. The program asks `api.github.com` for the latest release. Drafts, prereleases, other systems and
   versions that are not newer are not offered. Versions are compared as numbers: 0.1.10 is newer
   than 0.1.9.
2. After *Download and Install* it loads the list and its signature, checks the signature over the
   raw bytes, then loads the package and checks its size and SHA-256. Redirects are followed only to
   hosts of GitHub. The archive must contain exactly the files of the list.
3. After *Restart and Install* the windows close. The old program moves the replaced files to a
   backup folder on the same disk, puts the new ones in place and starts the new version.
4. When the new version has shown its first picture, the backup is removed. If it ends before that or
   shows nothing for 90 seconds, the old files come back and the old version starts again with a
   note. If the computer is switched off in between, the next start finishes the work.

Settings are in another folder and are not touched. Files in the program folder that the package does
not name are left alone. A folder that cannot be written is reported; the program never asks for
administrator rights.

## Making a release

```
python tools/release.py all --crt dynamic --out artifacts/release
python tools/windows_release.py pack
python tools/windows_release.py sign      # project owner
python tools/windows_release.py verify
python tools/windows_release.py publish
```

`publish` checks: valid signature; program built with the public key and from exactly the public
`main`; checks of that commit green; privacy check clean; nothing open for Windows in
`release.py check --scope windows`; tag not used yet. Then it makes a draft for that commit, loads
the files back, compares them, publishes, and downloads and verifies once more without an account.
It never changes an existing tag or file.

The checks on GitHub do not upload a package, and no key is stored there. After publishing, start the
workflow *Windows package* with the tag: it downloads the public files, checks and runs them.

## The signing key

`tools/update_key.ps1 create` makes the key on the computer of the project owner, in the certificate
store of the Windows user, writes the public half into the source and asks for a folder and a
password for a backup. The private half is not printed and is not in this repository, in a build or on
GitHub. How to restore and how to change the key is described at the top of that file. The key must
exist before the first version is built: a program without a key reports new versions, but does not
install them.
