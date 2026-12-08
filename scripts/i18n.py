#!/usr/bin/env python3
"""Kiểm tra / cập nhật bản dịch tiếng Anh (tiếng Việt là ngôn ngữ gốc).

  scripts/i18n.py check   -> báo chuỗi thiếu bản dịch hoặc bản dịch thừa (mã thoát 1 nếu có lỗi)
  scripts/i18n.py sync    -> thêm mục trống cho chuỗi mới vào en.po / en.json, giữ bản dịch cũ

Nguồn:
  - Giao diện: mọi @tr("...") trong crates/app/ui/*.slint  -> crates/app/lang/en/LC_MESSAGES/switch-sound-app.po
  - Mã Rust:   mọi t!("...") / i18n::tr("...") trong crates/*/src             -> crates/core/locales/en.json
"""
import json, pathlib, re, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
PO = ROOT / "crates/app/lang/en/LC_MESSAGES/switch-sound-app.po"
JSON = ROOT / "crates/core/locales/en.json"
LIT = r'"((?:[^"\\]|\\.)*)"'


def slint_ids():
    ids = []
    for f in sorted((ROOT / "crates/app/ui").rglob("*.slint")):
        for m in re.finditer(r'@tr\(' + LIT, f.read_text()):
            if m.group(1) not in ids:
                ids.append(m.group(1))
    return ids


def rust_ids():
    ids = []
    for f in sorted(ROOT.glob("crates/*/src/**/*.rs")):
        code = "\n".join(l.split("//")[0] if l.lstrip().startswith("//") else l for l in f.read_text().splitlines())
        # t!("...") -> String; i18n::tr("...") -> &'static str (dùng khi hàm phải trả &'static str)
        for m in re.finditer(r'(?:\bt!|\bi18n::tr)\(\s*' + LIT, code):
            s = bytes(m.group(1), "utf-8").decode("unicode_escape").encode("latin-1").decode("utf-8")
            if s not in ids:
                ids.append(s)
    return ids


def read_po():
    out, msgid = {}, None
    for line in PO.read_text().splitlines() if PO.exists() else []:
        if line.startswith("msgid "):
            msgid = line[6:].strip()[1:-1]
        elif line.startswith("msgstr ") and msgid is not None:
            if msgid:
                out[msgid] = line[7:].strip()[1:-1]
            msgid = None
    return out


def write_po(entries):
    head = ('msgid ""\nmsgstr ""\n"Project-Id-Version: switch-sound\\n"\n"Language: en\\n"\n'
            '"MIME-Version: 1.0\\n"\n"Content-Type: text/plain; charset=UTF-8\\n"\n'
            '"Content-Transfer-Encoding: 8bit\\n"\n"Plural-Forms: nplurals=2; plural=(n != 1);\\n"\n')
    body = "".join(f'\nmsgid "{k}"\nmsgstr "{v}"\n' for k, v in entries)
    PO.parent.mkdir(parents=True, exist_ok=True)
    PO.write_text(head + body)


def main():
    cmd = sys.argv[1] if len(sys.argv) > 1 else "check"
    ui, po = slint_ids(), read_po()
    rs = rust_ids()
    js = json.loads(JSON.read_text()) if JSON.exists() else {}
    if cmd == "sync":
        write_po([(k, po.get(k, "")) for k in ui])
        JSON.write_text(json.dumps({k: js.get(k, "") for k in rs}, ensure_ascii=False, indent=2) + "\n")
        print(f"giao diện: {len(ui)} chuỗi, Rust: {len(rs)} chuỗi")
        return 0
    bad = 0
    for k in ui:
        if not po.get(k):
            print(f"[ui] thiếu bản dịch: {k}"); bad += 1
    for k in po:
        if k not in ui:
            print(f"[ui] thừa (không còn dùng): {k}"); bad += 1
    for k in rs:
        if not js.get(k):
            print(f"[rust] thiếu bản dịch: {k}"); bad += 1
    for k in js:
        if k not in rs:
            print(f"[rust] thừa (không còn dùng): {k}"); bad += 1
    print(f"giao diện {len(ui)} chuỗi, Rust {len(rs)} chuỗi, {bad} lỗi")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
