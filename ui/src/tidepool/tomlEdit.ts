// Change single values in config.toml while keeping its comments and layout.

type TomlValue = string | number | boolean;

function escapeRe(s: string) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** [start, end) line indexes of a `[section]` body, or null. */
function sectionRange(lines: string[], section: string): [number, number] | null {
  const header = new RegExp(`^\\s*\\[\\s*${escapeRe(section)}\\s*\\]\\s*(#.*)?$`);
  const start = lines.findIndex((l) => header.test(l));
  if (start < 0) return null;
  let end = lines.length;
  for (let i = start + 1; i < lines.length; i++) {
    if (/^\s*\[/.test(lines[i])) {
      end = i;
      break;
    }
  }
  return [start + 1, end];
}

const VALUE = String.raw`("(?:[^"\\]|\\.)*"|'[^']*'|[^#\n]*?)`;

function keyLine(key: string) {
  return new RegExp(`^(\\s*${escapeRe(key)}\\s*=\\s*)${VALUE}(\\s*(?:#.*)?)$`);
}

function encode(v: TomlValue) {
  return typeof v === "string" ? JSON.stringify(v) : String(v);
}

function decode(raw: string): TomlValue {
  const t = raw.trim();
  if (t.startsWith('"')) {
    try {
      return JSON.parse(t);
    } catch {
      return t.slice(1, -1);
    }
  }
  if (t.startsWith("'")) return t.slice(1, -1);
  if (t === "true" || t === "false") return t === "true";
  const n = Number(t);
  return Number.isFinite(n) && t !== "" ? n : t;
}

export function getTomlValue(text: string, section: string, key: string): TomlValue | undefined {
  const lines = text.split(/\r?\n/);
  const range = sectionRange(lines, section);
  if (!range) return undefined;
  const re = keyLine(key);
  for (let i = range[0]; i < range[1]; i++) {
    const m = lines[i].match(re);
    if (m) return decode(m[2]);
  }
  return undefined;
}

export function setTomlValue(text: string, section: string, key: string, value: TomlValue): string {
  const eol = text.includes("\r\n") ? "\r\n" : "\n";
  const lines = text.split(/\r?\n/);
  const range = sectionRange(lines, section);
  const line = `${key} = ${encode(value)}`;
  if (!range) {
    while (lines.length && lines[lines.length - 1].trim() === "") lines.pop();
    lines.push("", `[${section}]`, line, "");
    return lines.join(eol);
  }
  const re = keyLine(key);
  for (let i = range[0]; i < range[1]; i++) {
    const m = lines[i].match(re);
    if (m) {
      lines[i] = `${m[1]}${encode(value)}${m[3]}`;
      return lines.join(eol);
    }
  }
  // Not set yet: add it after the section's last setting.
  let at = range[0];
  for (let i = range[0]; i < range[1]; i++) if (/^\s*[A-Za-z0-9_"'-]+\s*=/.test(lines[i])) at = i + 1;
  lines.splice(at, 0, line);
  return lines.join(eol);
}
