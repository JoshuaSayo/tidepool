// The download console, made readable: colored lines, a tally of what
// happened, a "problems only" filter and a copy button.
import { useEffect, useMemo, useRef, useState } from "react";
import { ContentCopy, Done } from "@mui/icons-material";
import { alpha, Box, Chip, IconButton, Stack, ToggleButton, ToggleButtonGroup, Tooltip } from "@mui/material";
import Ansi from "ansi-to-react";

import { tide } from "./theme";

type Kind = "ok" | "error" | "warn" | "skip" | "note" | "rule" | "plain";

const COLORS: Record<Kind, string> = {
  ok: "#86efac",
  error: "#fca5a5",
  warn: "#fcd34d",
  skip: tide.muted,
  note: "#a5c8ff",
  rule: alpha(tide.muted, 0.5),
  plain: tide.text,
};

// eslint-disable-next-line no-control-regex
const ANSI = /\x1b\[[0-9;]*m/g;

export function lineKind(line: string): Kind {
  const l = line.replace(ANSI, "").trim();
  if (!l) return "plain";
  if (/^-{4,}$|^={3,}/.test(l)) return "rule";
  if (/^↳/.test(l)) return "error";
  if (/^(❌|⛔)|\berror\b|failed:/i.test(l) && !/\b0 failed\b/.test(l)) return "error";
  if (/^(✅|✔)|^Downloaded |^Moved |complete\.?$/i.test(l)) return "ok";
  if (/^(⚠️|⏳|🚫)|rate limit|can't stream/i.test(l)) return "warn";
  if (/^(⏭️|⏭)|already downloaded|^Exists |^Skipping/i.test(l)) return "skip";
  if (/^(🔁|🔎|🎵|📁|📄|⚙️|🕖|🧹|🔄|ℹ️)/.test(l)) return "note";
  return "plain";
}

function tally(lines: string[]) {
  let done = 0;
  let skipped = 0;
  let problems = 0;
  for (const line of lines) {
    const l = line.replace(ANSI, "").trim();
    if (/^✅ (Downloaded|Overwrote) /.test(l)) done++;
    else if (/^⏭️ (Already downloaded|Exists) /.test(l)) skipped++;
    const k = lineKind(l);
    // "↳" lines detail the problem on the line above.
    if ((k === "error" || k === "warn") && !/^(⏳|↳)/.test(l)) problems++;
  }
  return { done, skipped, problems };
}

export function ConsoleLog({ output }: { output: string }) {
  const [filter, setFilter] = useState<"all" | "problems">("all");
  const [copied, setCopied] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const stick = useRef(true);

  const lines = useMemo(() => (output || "").split("\n").filter((l, i, a) => l.trim() || i < a.length - 1), [output]);
  const counts = useMemo(() => tally(lines), [lines]);
  const shown = useMemo(
    () => (filter === "all" ? lines : lines.filter((l) => ["error", "warn"].includes(lineKind(l)))),
    [lines, filter],
  );

  // Follow new lines unless the reader scrolled up.
  useEffect(() => {
    const el = box.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [shown]);

  return (
    <Box sx={{ display: "flex", flexDirection: "column", minHeight: 0, flex: "1 1 auto" }}>
      <Stack direction="row" sx={{ alignItems: "center", gap: { xs: 0.75, sm: 1 }, px: { xs: 2.25, sm: 3 }, pb: 1.5, flexWrap: "wrap" }}>
        <Chip size="small" label={`${counts.done} downloaded`} sx={{ color: COLORS.ok, bgcolor: alpha(COLORS.ok, 0.1) }} />
        <Chip size="small" label={`${counts.skipped} already there`} sx={{ color: tide.muted, bgcolor: alpha(tide.muted, 0.12) }} />
        <Chip
          size="small"
          label={`${counts.problems} problem${counts.problems === 1 ? "" : "s"}`}
          sx={{
            color: counts.problems ? COLORS.error : tide.muted,
            bgcolor: alpha(counts.problems ? COLORS.error : tide.muted, 0.12),
          }}
        />
        <Box sx={{ flex: "1 1 auto" }} />
        <ToggleButtonGroup size="small" exclusive value={filter} onChange={(_e, v) => v && setFilter(v)}>
          <ToggleButton value="all" sx={{ px: 1.5, py: 0.25 }}>
            All
          </ToggleButton>
          <ToggleButton value="problems" sx={{ px: 1.5, py: 0.25 }}>
            Problems
          </ToggleButton>
        </ToggleButtonGroup>
        <Tooltip title={copied ? "Copied" : "Copy the whole log"}>
          <IconButton
            size="small"
            onClick={async () => {
              await navigator.clipboard?.writeText((output || "").replace(ANSI, ""));
              setCopied(true);
              setTimeout(() => setCopied(false), 1500);
            }}
          >
            {copied ? <Done fontSize="small" /> : <ContentCopy fontSize="small" />}
          </IconButton>
        </Tooltip>
      </Stack>
      <Box
        ref={box}
        data-testid="console-log"
        onScroll={(e) => {
          const el = e.currentTarget;
          stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
        }}
        sx={{
          bgcolor: tide.abyss,
          borderTop: `1px solid ${tide.line}`,
          borderBottom: `1px solid ${tide.line}`,
          flex: "1 1 auto",
          fontFamily: '"Cascadia Code", "Cascadia Mono", Consolas, Menlo, monospace',
          fontSize: { xs: "0.72rem", sm: "0.78rem" },
          lineHeight: { xs: 1.5, sm: 1.65 },
          minHeight: 240,
          overflow: "auto",
          px: { xs: 2, sm: 3 },
          py: 1.5,
        }}
      >
        {shown.length === 0 && (
          <Box sx={{ color: tide.muted, py: 2 }}>{filter === "problems" ? "No problems so far." : "Waiting for output…"}</Box>
        )}
        {shown.map((line, i) => {
          const kind = lineKind(line);
          return (
            <Box
              key={i}
              sx={{
                color: COLORS[kind],
                pl: "1.6em",
                textIndent: "-1.6em",
                whiteSpace: "pre-wrap",
                wordBreak: "break-word",
              }}
            >
              <Ansi linkify={false} useClasses={false}>
                {line || " "}
              </Ansi>
            </Box>
          );
        })}
      </Box>
    </Box>
  );
}
