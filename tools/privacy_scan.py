#!/usr/bin/env python3
"""Looks for personal and machine-specific data in a source tree or in a built binary
(standard library only).

    python tools/privacy_scan.py tree DIR [OUT.json]     # every file under DIR
    python tools/privacy_scan.py exe FILE [OUT.json]     # a Windows binary
    python tools/privacy_scan.py needles                 # how many identity words are known (never which)

What counts as identity is read from this machine when the scan runs and is written nowhere: the
Windows user name, the profile folder, the computer name, Git's user.name and user.email, and any
line of the untracked file `.privacy-needles.local` in the repository root (one word or phrase a
line: a real name, an institution, a host). **A value found is never printed or stored.** A report
holds the category, the count and the place.

Findings are `blocking` (identity, profile paths of a real user, secrets, patient files),
`review` (things a person should look at once: other e-mail addresses, network addresses,
identifiers that look like DICOM instance UIDs, pictures, logs) or `expected` (addresses of
third-party authors inside license texts and inventories, which must stay). Exit status 1 means
blocking findings. A clean report is not proof: a scan finds patterns, not meaning.
"""
import json
import os
import re
import struct
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LOCAL_NEEDLES = ".privacy-needles.local"
# Third-party names and addresses in these places are attribution that licenses require.
ATTRIBUTION = ("docs/licenses/", "docs/sbom/", "THIRD_PARTY_NOTICES.md", "Cargo.lock")
# Made-up names in tests and examples (path component after `Users`), and placeholders of reports.
SYNTHETIC_USERS = {"biri", "name", "user", "username", "kullanici", "public", "default", "x"}
SKIP_DIRS = {".git", "target", "__pycache__"}
TEXT_LIMIT = 8 * 1024 * 1024
LEVELS = ("blocking", "review", "expected")

EMAIL = re.compile(rb"[A-Za-z0-9][A-Za-z0-9._%+\-]{0,63}@[A-Za-z0-9][A-Za-z0-9.\-]{0,62}\.[A-Za-z]{2,24}")
# A profile folder: the Users folder of a drive in any case, or the Unix home folders where a
# path starts (not inside a URL or a list of key names). The first folder below it is the name.
PROFILE = re.compile(
    rb"(?:[A-Za-z]:[\\/]{1,2}[Uu][Ss][Ee][Rr][Ss][\\/]{1,2}|(?<![A-Za-z0-9._\-/])/(?:Users|home)/)"
    rb"([^\\/\x00-\x1f\"'<>|*?:()\[\]]{1,64})")
DRIVE = re.compile(rb"(?<![A-Za-z0-9])([A-Za-z]):[\\/](?![\\/])([A-Za-z0-9_.\-]{1,64})[\\/]")
IPV4 = re.compile(rb"(?<![\d.])(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})(?![\d.])")
UID = re.compile(rb"(?<![\d.])[0-2](?:\.\d{1,20}){6,}(?![\d.])")
SECRETS = [
    ("private-key", re.compile(rb"-----BEGIN (?:[A-Z ]+ )?PRIVATE KEY-----")),
    ("access-token", re.compile(rb"(?:AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{40,}|"
                                rb"xox[baprs]-[A-Za-z0-9\-]{10,}|sk-[A-Za-z0-9_\-]{32,})")),
    ("credential-assignment", re.compile(
        rb"(?i)(?:password|passwd|parola|sifre|\xc5\x9fifre|secret|api[_\-]?key|access[_\-]?token|auth[_\-]?token)"
        rb"\s*[:=]\s*[\"'][^\"'\s]{8,}[\"']")),
    # A link to a file of one computer, as a browser writes it into a saved page.
    ("local-file-link", re.compile(rb"(?i)\bfile:/{2,3}(?:[a-z](?::|%3a)|localhost/|users/|home/|mnt/)")),
    ("url-credentials", re.compile(rb"[a-z][a-z0-9+.\-]{1,12}://[^\s/:@\"']{1,64}:[^\s/:@\"']{1,64}@")),
]
AGENT = re.compile(rb"(?i)\b(claude|anthropic|chatgpt|openai|copilot|co-authored-by)\b")
ONEDRIVE = re.compile(rb"(?i)onedrive")
INSTITUTION = re.compile(
    rb"(?i)\b(hastane\w*|hospital|\xc3\xbcniversite\w*|university|ae ?title|aetitle|pacs)\b")
PICTURES = (".png", ".jpg", ".jpeg", ".bmp", ".gif", ".tif", ".tiff", ".webp")
RECORDS = (".log", ".dmp", ".mdmp", ".etl", ".trace", ".jsonl", ".pcap")
AGENT_FILES = ("claude.md", "agents.md", "basla.md", ".claude", ".serena", ".cursor", ".aider")
NETWORK_DLLS = ("ws2_32.dll", "wsock32.dll", "winhttp.dll", "wininet.dll", "urlmon.dll", "mswsock.dll",
                "iphlpapi.dll", "dnsapi.dll", "webio.dll")


def git(*args):
    try:
        out = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, timeout=20)
        return out.stdout.decode("utf-8", "replace").strip()
    except (OSError, subprocess.SubprocessError):
        return ""


def needles():
    """Identity words of this machine and person, lower case. Never printed."""
    found = set()
    env = os.environ
    for value in (env.get("USERNAME"), env.get("USER"), env.get("COMPUTERNAME"),
                  os.path.basename((env.get("USERPROFILE") or env.get("HOME") or "").rstrip("\\/")),
                  git("config", "user.name"), git("config", "user.email")):
        if value:
            found.add(value.strip().lower())
            if "@" in value:
                found.add(value.split("@")[0].strip().lower())
    try:
        with open(os.path.join(ROOT, LOCAL_NEEDLES), encoding="utf-8") as f:
            found.update(line.strip().lower() for line in f if line.strip() and not line.startswith("#"))
    except OSError:
        pass
    return sorted(n for n in found if len(n) >= 4)


def needle_patterns(words):
    """For every word: a pattern for bytes as text, and one for UTF-16LE (ASCII words only)."""
    out = []
    for w in words:
        raw = re.escape(w.encode("utf-8"))
        # A short word is a finding only as a whole word; a long one anywhere.
        text = rb"(?i)(?<![A-Za-z0-9])" + raw + rb"(?![A-Za-z0-9])" if len(w) < 8 else rb"(?i)" + raw
        out.append((re.compile(text), wide(w) if w.isascii() else None))
    return out


def wide(pattern_text):
    """An ASCII literal as a case-insensitive UTF-16LE pattern."""
    return re.compile(b"".join(
        (b"[" + re.escape(c.lower().encode()) + re.escape(c.upper().encode()) + b"]" if c.isalpha()
         else re.escape(c.encode())) + rb"\x00" for c in pattern_text))


class Report:
    def __init__(self, subject):
        self.doc = {"schema": "leandicom-privacy-scan/1", "subject": subject,
                    "note": "Counts and places only. A value found is never written here.",
                    "blocking": {}, "review": {}, "expected": {}}

    def add(self, level, category, place, count=1):
        if count:
            bucket = self.doc[level].setdefault(category, {"count": 0, "places": {}})
            bucket["count"] += count
            bucket["places"][place] = bucket["places"].get(place, 0) + count

    def finish(self):
        for level in LEVELS:
            self.doc[level] = {k: {"count": v["count"], "places": dict(sorted(v["places"].items()))}
                               for k, v in sorted(self.doc[level].items())}
        self.doc["blocking_total"] = sum(v["count"] for v in self.doc["blocking"].values())
        self.doc["review_total"] = sum(v["count"] for v in self.doc["review"].values())
        self.doc["expected_total"] = sum(v["count"] for v in self.doc["expected"].values())
        self.doc["result"] = "BLOCKED" if self.doc["blocking_total"] else "no blocking finding"
        return self.doc


def scan_bytes(report, place, data, words, attribution=False, binary=False):
    """The checks that are the same for a text file and for a binary."""
    lowered_identity = {w for w in needles_cache["words"] if "@" in w}
    for ascii_, utf16 in words:
        n = len(ascii_.findall(data)) + (len(utf16.findall(data)) if utf16 and binary else 0)
        report.add("blocking", "identity", place, n)
    real, synthetic = 0, 0
    for m in PROFILE.finditer(data):
        name = m.group(1).decode("utf-8", "replace").strip().lower()
        if not re.search(r"[a-z0-9]", name):
            continue
        if name in SYNTHETIC_USERS or name.startswith(("%", "$", "{", "<", "~")):
            synthetic += 1
        else:
            real += 1
    report.add("blocking", "user-profile-path", place, real)
    report.add("review", "user-profile-path-synthetic", place, synthetic)
    if binary:
        for literal in (":\\Users\\", "/Users/", "/home/", "OneDrive", "AppData\\", "USERPROFILE", "COMPUTERNAME="):
            report.add("blocking" if "Users" in literal or literal == "/home/" else "review",
                       "utf16-" + literal.strip(":\\/=").lower(), place, len(wide(literal).findall(data)))
    for name, rx in SECRETS:
        report.add("blocking", name, place, len(rx.findall(data)))
    other = 0
    for m in EMAIL.finditer(data):
        text = m.group(0).decode("ascii", "replace").lower()
        if text in lowered_identity:
            continue  # counted as identity above
        if text.endswith((".png", ".jpg", ".rs", ".md")) or text.split("@")[1].startswith(("2x.", "3x.")):
            continue
        other += 1
    report.add(*(("expected", "email-attribution") if attribution else ("review", "email-other")), place, other)
    report.add("review", "onedrive-word", place, len(ONEDRIVE.findall(data)))
    if not attribution:
        ips = 0
        for m in IPV4.finditer(data):
            parts = [int(x) for x in m.groups()]
            if all(p <= 255 for p in parts) and parts[0] not in (0, 1, 2) and parts != [127, 0, 0, 1] \
                    and parts != [255, 255, 255, 255]:
                ips += 1
        report.add("review", "ipv4-like", place, ips)


def scan_tree(directory):
    words = needle_patterns(needles_cache["words"])
    report = Report({"kind": "tree", "files": 0, "bytes": 0})
    base = os.path.abspath(directory)
    for folder, dirs, files in os.walk(base):
        dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS)
        for d in dirs:
            if d.lower() in AGENT_FILES:
                report.add("review", "agent-session-file", os.path.relpath(os.path.join(folder, d), base).replace("\\", "/"))
        for name in sorted(files):
            full = os.path.join(folder, name)
            rel = os.path.relpath(full, base).replace("\\", "/")
            report.doc["subject"]["files"] += 1
            size = os.path.getsize(full)
            report.doc["subject"]["bytes"] += size
            low = name.lower()
            for ascii_, _ in words:
                report.add("blocking", "identity-in-file-name", rel, len(ascii_.findall(rel.encode("utf-8"))))
            if low in AGENT_FILES or low.startswith("prompt"):
                report.add("review", "agent-session-file", rel)
            if low.endswith(PICTURES):
                report.add("review", "picture", rel)
            if low.endswith(RECORDS):
                report.add("review", "log-or-dump", rel)
            if low.endswith((".dcm", ".dicom", ".ima")):
                report.add("blocking", "dicom-file", rel)
            if low.endswith((".zip", ".7z", ".rar", ".tar", ".gz", ".exe", ".dll", ".pdb", ".msi")):
                report.add("review", "archive-or-binary", rel)
            if low in (".env", "id_rsa", "id_ed25519") or low.endswith((".pem", ".pfx", ".p12", ".key", ".kdbx")):
                report.add("blocking", "key-or-secret-file", rel)
            with open(full, "rb") as f:
                data = f.read(TEXT_LIMIT)
            if data[128:132] == b"DICM":
                report.add("blocking", "dicom-file", rel)
            attribution = rel.startswith(ATTRIBUTION)
            scan_bytes(report, rel, data, words, attribution=attribution)
            if b"\0" in data[:4096] or attribution:
                continue
            report.add("review", "agent-mention", rel, len(AGENT.findall(data)))
            report.add("review", "institution-word", rel, len(INSTITUTION.findall(data)))
            uids = [u for u in UID.findall(data) if not u.startswith(b"1.2.840.10008.")]
            report.add("review", "uid-like-not-standard", rel, len(uids))
            drives = [m for m in DRIVE.finditer(data) if m.group(2).lower() != b"users"]
            report.add("review", "absolute-windows-path", rel, len(drives))
    return report.finish()


# ---------------------------------------------------------------- binary

def pe_facts(data):
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise ValueError("not a PE file")
    count, stamp = struct.unpack_from("<HI", data, pe + 6)
    opt_size = struct.unpack_from("<H", data, pe + 20)[0]
    opt = pe + 24
    magic = struct.unpack_from("<H", data, opt)[0]
    subsystem = struct.unpack_from("<H", data, opt + 68)[0]
    dirs = opt + (112 if magic == 0x20B else 96)
    sections = []
    for i in range(count):
        o = opt + opt_size + 40 * i
        name = data[o:o + 8].rstrip(b"\0").decode("ascii", "replace")
        vsize, va, rsize, raw = struct.unpack_from("<IIII", data, o + 8)
        sections.append((name, va, max(vsize, rsize), raw))

    def offset(rva):
        for _, va, size, raw in sections:
            if va <= rva < va + size:
                return rva - va + raw
        raise ValueError("address outside the sections")

    def text(rva):
        o = offset(rva)
        return data[o:data.index(b"\0", o)].decode("ascii", "replace")

    imports = []
    table = struct.unpack_from("<I", data, dirs + 8)[0]
    if table:
        o = offset(table)
        while True:
            entry = struct.unpack_from("<IIIII", data, o)
            if not entry[3]:
                break
            imports.append(text(entry[3]))
            o += 20
    delay = bool(struct.unpack_from("<I", data, dirs + 8 * 13)[0])
    debug = []
    rva, size = struct.unpack_from("<II", data, dirs + 8 * 6)
    kinds = {1: "coff", 2: "codeview", 4: "misc", 9: "borland", 12: "vc-feature", 13: "pogo", 14: "iltcg",
             16: "repro", 20: "ex-dll-characteristics"}
    if rva:
        o = offset(rva)
        for i in range(size // 28):
            _, _, _, _, kind, length, _, raw = struct.unpack_from("<IIHHIIII", data, o + 28 * i)
            row = {"type": kinds.get(kind, str(kind)), "bytes": length}
            if kind == 2 and data[raw:raw + 4] == b"RSDS":
                path = data[raw + 24:data.index(b"\0", raw + 24)].decode("utf-8", "replace")
                row["pdb_is_bare_file_name"] = not re.search(r"[\\/:]", path)
                row["pdb_name"] = path if row["pdb_is_bare_file_name"] else "(a path: not shown)"
            debug.append(row)
    resources = {}
    rva = struct.unpack_from("<I", data, dirs + 8 * 2)[0]
    if rva:
        o = offset(rva)
        named, ids = struct.unpack_from("<HH", data, o + 12)
        names = {3: "icon", 14: "group-icon", 16: "version", 24: "manifest"}
        for i in range(named + ids):
            ident, child = struct.unpack_from("<II", data, o + 16 + 8 * i)
            if child & 0x80000000:
                sub = o + (child & 0x7FFFFFFF)
                a, b = struct.unpack_from("<HH", data, sub + 12)
                resources[names.get(ident, str(ident))] = a + b
    return {
        "pe": "PE32+" if magic == 0x20B else "PE32",
        "subsystem": {2: "windows-gui", 3: "console"}.get(subsystem, str(subsystem)),
        "timestamp_field": f"{stamp:#010x}",
        "sections": [s[0] for s in sections],
        "imports": sorted(set(imports), key=str.lower),
        "delay_imports": delay,
        "debug_directory": debug,
        "resources": resources,
        "rich_header": b"Rich" in data[:pe],
    }


def scan_exe(path, build_dirs=()):
    words = needle_patterns(needles_cache["words"])
    with open(path, "rb") as f:
        data = f.read()
    name = os.path.basename(path)
    report = Report({"kind": "exe", "file": name, "bytes": len(data)})
    scan_bytes(report, name, data, words, binary=True)
    facts = pe_facts(data)
    report.doc["subject"].update(facts)
    for row in facts["debug_directory"]:
        if row.get("pdb_is_bare_file_name") is False:
            report.add("blocking", "pdb-path", name)
    net = [d for d in facts["imports"] if d.lower() in NETWORK_DLLS]
    report.doc["subject"]["network_libraries_imported"] = net
    # Places of this build: the folders themselves are machine facts, so only counts are kept.
    for label, folder in build_dirs:
        if not folder:
            continue
        for variant in {folder, folder.replace("\\", "/"), folder.replace("/", "\\")}:
            raw = variant.encode("utf-8")
            n = len(re.findall(re.escape(raw), data, re.I)) + len(wide(variant).findall(data))
            report.add("blocking", "build-folder-" + label, name, n)
    drives = {}
    for m in DRIVE.finditer(data):
        if m.group(2).lower() == b"users":
            continue
        key = (m.group(1) + b":\\" + m.group(2)).decode("ascii", "replace")
        if any(rx.search(key.encode()) for rx, _ in words):
            continue  # identity: counted above, never shown
        drives[key] = drives.get(key, 0) + 1
    # Not personal by themselves (examples in help texts, system folders); shown for a person to judge.
    report.doc["subject"]["absolute_path_prefixes"] = dict(sorted(drives.items()))
    report.doc["subject"]["remapped_source_roots"] = {
        k.decode(): len(re.findall(re.escape(k) + rb"[\\/]", data))
        for k in (b"/cargo", b"/rustc", b"/rustup", b"/leandicom-rs", b"/target", b"/user-profile", b"/workspace")}
    return report.finish()


needles_cache = {"words": []}


def main(argv):
    needles_cache["words"] = needles()
    if argv == ["needles"]:
        print(f"{len(needles_cache['words'])} identity words known on this machine (not shown)")
        return 0
    if len(argv) in (2, 3) and argv[0] in ("tree", "exe"):
        if not needles_cache["words"]:
            print("no identity word could be read from this machine: the identity check would be empty")
            return 2
        doc = scan_tree(argv[1]) if argv[0] == "tree" else scan_exe(argv[1])
        doc["identity_words_known"] = len(needles_cache["words"])
        text = json.dumps(doc, indent=1, ensure_ascii=False) + "\n"
        if len(argv) == 3:
            with open(argv[2], "w", encoding="utf-8", newline="\n") as f:
                f.write(text)
        summary = {level: {k: v["count"] for k, v in doc[level].items()} for level in LEVELS}
        print(json.dumps(summary, ensure_ascii=False))
        print(doc["result"])
        return 1 if doc["blocking_total"] else 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main(sys.argv[1:]))
