# Privacy

LeanDicom reads files of one computer and draws them. This document says what it does with the
data it reads, what it writes, and what you have to look after yourself.

For education, research, and software development. Not for clinical use.

## What the program does not do

- It opens no network connection by itself. There is no PACS client, no telemetry, no crash upload
  and no account. The one exception is the check for updates, below.
- It does not change, move or delete the files you open.
- It keeps no list of opened folders, no history and no log of studies.

## Check for updates

*Settings › About › Check for Updates…* asks the public GitHub interface for the latest release of
this project. A daily automatic check exists as a choice on the same page; it is off until you
switch it on. The request is a plain HTTPS `GET` with the program name `LeanDicom` and the accepted
content type. It holds no account, no identifier of you or your computer, no installed version, no
file name and nothing about the studies you open. As with any web page, GitHub and the network in
between see your IP address and the time; [GitHub's privacy statement](https://docs.github.com/site-policy/privacy-policies/github-general-privacy-statement)
applies to that. The system proxy is used if one is set.

A new version is downloaded only after *Download and Install* and installed only after *Restart and
Install*. Without the check the program works fully offline. The choice, the day of the last
automatic check and a skipped version are kept in `guncelleme.txt` next to the settings.

`python tools/release.py verify` fails a build that imports a network library other than WinHTTP,
which this function uses.

## What it shows

Patient name, patient ID, birth date, study and series text are shown on screen as they are in
the files: in the patient strip, the tabs, the series list, the corner text of the images and
the DICOM Information window. The corner text can be reduced under **Settings**; that changes the
display only.

## What it writes

| What | Where | Contents |
|---|---|---|
| Settings | `%LOCALAPPDATA%\LeanDicom-RS\tercihler.txt` and its backups | theme, profiles, shortcuts, toolbar layout, window presets you named; no patient data, no paths |
| Window position | `%LOCALAPPDATA%\LeanDicom-RS\pencere.txt` | position and size of the main window |
| Answer to the intended-use notice | `%LOCALAPPDATA%\LeanDicom-RS\kullanim-uyarisi.txt` | the version of the notice that was accepted |
| Start-up error | `%LOCALAPPDATA%\LeanDicom-RS\baslatma-hatasi.txt` | the reason the program could not start; written only then |
| Exported settings | the folder you choose | the same contents as the settings file |
| Saved images and exported DICOM files | the folder you choose | see below |
| Segmentations, surfaces and measurements | the folder you choose | see below |

The file names keep the wording of earlier versions so that existing installations keep working.
`--prefs-dir <folder>` moves these files to another folder; `--no-prefs` neither reads nor writes
the settings for one session.

## Saving and exporting

**Export DICOM does not de-identify.** It copies the source files byte for byte. Every name, ID,
date and UID in them is in the copies. The program asks for confirmation before it writes them.

**Save as PNG writes what is on screen.** With the overlay on, that includes the corner text
with patient and study data. With the overlay off, text that is part of the pixels remains:
ultrasound, secondary capture, dose reports and scanned documents often carry burned-in names.
The program cannot detect or remove burned-in text.

**Volumetry.** A project file (`.ldseg`) holds the DICOM identifiers of the images, the date of the examination and
the names you gave the segments, but no patient name and no patient number. A DICOM Segmentation holds the
identifiers too; with **Include patient and study details** also name, number and birth date. Neither is
anonymous: with the identifiers an archive finds the patient. NIfTI, surfaces, CSV and JSON hold no
identifiers of the images, but the names of your segments; a face can be recognized in a surface of
the skin.

File names proposed for saved files are neutral: they do not contain the patient name or ID.

Check every file before you pass it on.

## Reports of the self-checks

`--scan-report`, `--compat-audit` and the `--*-smoke` options write reports for development. The
compatibility audit writes a full report for local use and a separate summary for sharing that
leaves out names, IDs, UIDs, dates and paths. Do not publish a report made from real data without
reading it.

## If you report a problem

Do not upload real patient files, screenshots that show a person's data, or logs and reports made
from real studies, to an issue, a pull request or a discussion. Reproduce the problem with
generated data instead:

```
lean-viewer.exe --demo
lean-viewer.exe --make-fixture <name> <new folder>
```

If a problem only appears with real data, describe the properties of the data (modality,
transfer syntax, matrix size, bit depth, number of frames) and leave the data out.

## Your responsibility

LeanDicom is a tool for education, research, and software development. If you open data of real
people with it, the law of your country and the rules of your institution apply to you, not to
the program: lawful basis, de-identification, storage, transfer. The program gives no assurance
of compliance with any such rule.

## Building without personal data

A plain `cargo build` writes the folders of your Cargo and Rust installation, and with them
usually your user name, into the program. `python tools/release.py all` builds without them and
checks the result; see [BUILDING.md](BUILDING.md).
