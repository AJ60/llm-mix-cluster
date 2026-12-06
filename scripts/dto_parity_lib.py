"""Shared declaration parsers for the DTO parity guards.

`check_android_register_parity.py`, `check_request_dto_parity.py` and their
unit tests all read a wire contract out of source rather than a live server:

- Rust request DTOs are `#[derive(Deserialize)]` structs whose serde names
  (`rename_all`, `alias`) define what the backend accepts.
- TypeScript request DTOs are `export interface` declarations in
  `src/types/starCluster.ts` whose field names and declared types define what
  the UI is allowed to send.
- JavaScript/Android payloads are plain JSON maps; their Python values give the
  JSON type actually put on the wire.

Anything this module cannot classify raises instead of defaulting to a
permissive type, so a new `Vec<f32>` field or `'a' | 'b'` union cannot be
quietly skipped by a guard.
"""

import re
from pathlib import Path

RUST_JSON_TYPES = {
    "String": "string",
    "bool": "boolean",
    "f64": "number",
    "f32": "number",
    "u8": "number",
    "u16": "number",
    "u32": "number",
    "u64": "number",
    "i32": "number",
    "i64": "number",
    "WorkerLoadState": "object",
    "WorkerLoadPhase": "string",
    # Opaque pass-through values (a preset object *or* a path string, a partial
    # tuning config, ...) carry no single JSON type.
    "serde_json::Value": "any",
}
ALIAS_RE = re.compile(r'alias\s*=\s*"([^"]+)"')
FIELD_RE = re.compile(r"^\s*(?:pub\s+)?(\w+)\s*:\s*(.+?),?\s*$")
RENAME_RE = re.compile(r'rename_all\s*=\s*"([^"]+)"')

TS_INTERFACE_RE = re.compile(
    r"export interface (\w+)(?:\s+extends\s+[\w, ]+)?\s*\{(.*?)\n\}", re.S
)
TS_FIELD_RE = re.compile(r"^\s*(\w+)(\?)?\s*:\s*(.+?);?\s*$")
# Named TypeScript aliases used by the request DTOs; a bare identifier we cannot
# classify is an error, never an implicit object.
TS_NAMED_TYPES = {
    "ClusterLinkType": "string",
    "NegotiatedProtocol": "string",
    "NodeOsType": "string",
    "ThermalState": "string",
    "SpeculativeMode": "string",
    "BackendTuningConfig": "object",
    "GgufModelPreset": "object",
    "WorkerLoadState": "object",
}
TS_ANY_TYPES = {"any", "unknown"}


def json_type(value):
    if isinstance(value, bool):
        return "boolean"
    if isinstance(value, (int, float)):
        return "number"
    if isinstance(value, str):
        return "string"
    if isinstance(value, dict):
        return "object"
    if isinstance(value, list):
        return "array"
    return "null"


def base_type(rust_type):
    stripped = rust_type.strip()
    while stripped.startswith("Option<") and stripped.endswith(">"):
        stripped = stripped[len("Option<"):-1].strip()
    return stripped


def rust_json_type(rust_type):
    base = base_type(rust_type)
    if base not in RUST_JSON_TYPES:
        raise RuntimeError(
            f"unsupported Rust field type {base!r}; add it to RUST_JSON_TYPES, and "
            "diff its keys like loadState if it is a struct"
        )
    return RUST_JSON_TYPES[base]


def wire_name_for(field, rename_all):
    if rename_all in (None, "snake_case"):
        return field
    if rename_all == "camelCase":
        head, *rest = field.split("_")
        return head + "".join(part[:1].upper() + part[1:] for part in rest)
    raise RuntimeError(f"unsupported serde rename_all {rename_all!r} for {field}")


def serde_rename_all(text, struct_start):
    """`rename_all` from the attribute block attached directly above the struct."""
    above = text[:struct_start].rstrip().splitlines()
    attrs = []
    while above and above[-1].lstrip().startswith("#["):
        attrs.append(above.pop())
    for attr in attrs:
        rename = RENAME_RE.search(attr)
        if rename:
            return rename.group(1)
    return None


def _read(source):
    source = Path(source)
    try:
        return source.read_text()
    except FileNotFoundError:
        raise RuntimeError(f"missing {source}")


def rust_struct_fields(struct_name, source):
    """Struct fields -> {rust field, accepted serde names, wire name, JSON type, optional}.

    serde accepts the Rust field name and every `alias`, so both spellings are
    part of one field's contract; `rename_all` adds the camelCase wire spelling
    the clients send. A field counts as reachable when any spelling is on the
    wire.
    """
    text = _read(source)
    match = re.search(
        rf"(?:pub\s+)?struct {struct_name}\s*\{{(.*?)\n\}}", text, re.S
    )
    if not match:
        raise RuntimeError(f"could not find {struct_name} in {source}")
    rename_all = serde_rename_all(text, match.start())

    fields = {}
    pending_aliases = []
    for line in match.group(1).splitlines():
        # One field may carry several spellings on one line:
        # `#[serde(alias = "model", alias = "modelPath")]`.
        aliases = ALIAS_RE.findall(line)
        if aliases:
            pending_aliases.extend(aliases)
            continue
        field = FIELD_RE.match(line)
        if not field:
            continue
        name, rust_type = field.group(1), field.group(2)
        wire = wire_name_for(name, rename_all)
        meta = {
            "names": {name, wire},
            "wire": wire,
            "type": rust_json_type(rust_type),
            "optional": base_type(rust_type) != rust_type.strip(),
        }
        if pending_aliases:
            meta["names"].update(pending_aliases)
            meta["wire"] = pending_aliases[-1]
        fields[name] = meta
        pending_aliases = []
    if not fields:
        raise RuntimeError(f"no fields parsed from {struct_name} in {source}")
    return fields


def ts_field_types(type_expr):
    """Declared JSON types of one TypeScript field as a frozenset.

    `T | undefined` and `?` are optionality, not a wire type; `null` is allowed
    on any optional field. A union keeps every alternative, so `string | {..}`
    accepts either shape. `any`/`unknown` disable the type comparison.
    """
    expr = type_expr.strip().rstrip(";").strip()
    types = set()
    for part in (piece.strip() for piece in expr.split("|")):
        if part in ("", "undefined", "null"):
            continue
        if part in TS_ANY_TYPES:
            return frozenset({"any"})
        if part.startswith(("Partial<", "Record<")):
            types.add("object")
            continue
        if part.endswith("[]") or part.startswith("Array<"):
            types.add("array")
            continue
        if part in ("string", "number", "boolean", "object"):
            types.add(part)
            continue
        if part[:1] in ("'", '"'):
            types.add("string")
            continue
        if part in TS_NAMED_TYPES:
            types.add(TS_NAMED_TYPES[part])
            continue
        raise RuntimeError(
            f"unsupported TypeScript type {part!r}; add it to TS_NAMED_TYPES"
        )
    if not types:
        raise RuntimeError(f"no JSON type in TypeScript type {type_expr!r}")
    return frozenset(types)


def ts_interface_fields(interface_name, source):
    """Interface fields -> {name, accepted names, wire name, JSON types, optional}."""
    text = _read(source)
    match = TS_INTERFACE_RE.search(text)
    while match and match.group(1) != interface_name:
        match = TS_INTERFACE_RE.search(text, match.end())
    if not match:
        raise RuntimeError(f"could not find interface {interface_name} in {source}")
    fields = {}
    for line in match.group(2).splitlines():
        line = line.strip()
        if not line or line.startswith("//") or line.startswith("*") or line.startswith("/*"):
            continue
        field = TS_FIELD_RE.match(line)
        if not field:
            continue
        name, optional, type_expr = field.group(1), field.group(2), field.group(3)
        fields[name] = {
            "names": {name},
            "wire": name,
            "type": ts_field_types(type_expr),
            "optional": bool(optional),
        }
    if not fields:
        raise RuntimeError(f"no fields parsed from interface {interface_name} in {source}")
    return fields


def type_matches(actual, declared):
    """Whether a payload JSON type satisfies a declared consumer type."""
    if declared == "any" or (isinstance(declared, frozenset) and "any" in declared):
        return True
    if isinstance(declared, frozenset):
        return actual in declared
    return actual == declared


def declared_label(declared):
    if declared == "any":
        return "any"
    if isinstance(declared, frozenset):
        return "|".join(sorted(declared))
    return str(declared)
