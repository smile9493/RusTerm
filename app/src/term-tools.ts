import type { Terminal, IDisposable, IMarker } from "@xterm/xterm";
import { DEFAULT_GUARD_PATTERNS, DEFAULT_HIGHLIGHT_RULES, type HighlightRule } from "./shared";

export function flagEmoji(countryCode?: string): string {
  const cc = (countryCode || "").trim().toUpperCase();
  if (!/^[A-Z]{2}$/.test(cc)) return "";
  return String.fromCodePoint(cc.charCodeAt(0) - 65 + 0x1f1e6, cc.charCodeAt(1) - 65 + 0x1f1e6);
}

export function matchGuardPattern(command: string, patterns: string[]): string | null {
  for (const p of patterns) {
    try {
      if (new RegExp(p, "i").test(command)) return p;
    } catch {
      // 忽略无效自定义正则
    }
  }
  return null;
}

export function compileGuardPatterns(custom?: string[]): string[] {
  return custom && custom.length ? custom : DEFAULT_GUARD_PATTERNS;
}

/** 可视行正则高亮装饰：80ms 节流 + 行 decoration 缓存避免泄漏 */
export class KeywordHighlighter {
  private markers: Array<{ id: string; disposable: IDisposable; marker: IMarker }> = [];
  private timer: ReturnType<typeof setTimeout> | null = null;
  private disposed = false;
  private rules: HighlightRule[] = DEFAULT_HIGHLIGHT_RULES;
  private enabled = true;

  constructor(private term: Terminal) {
    term.onWriteParsed(() => this.schedule());
  }

  configure(enabled: boolean, rules: HighlightRule[] | undefined): void {
    this.enabled = enabled;
    this.rules = rules && rules.length ? rules : DEFAULT_HIGHLIGHT_RULES;
    this.clear();
    this.schedule();
  }

  private clear(): void {
    for (const m of this.markers) {
      m.marker.dispose();
      m.disposable.dispose();
    }
    this.markers = [];
  }

  private schedule(): void {
    if (!this.enabled || this.disposed || this.timer) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.scan();
    }, 80);
  }

  private scan(): void {
    if (!this.enabled || this.disposed) return;
    this.clear();
    const buf = this.term.buffer.active;
    const start = Math.max(0, buf.viewportY - 5);
    const end = Math.min(buf.length, start + this.term.rows + 15);
    const compiled: Array<{ re: RegExp; rule: HighlightRule }> = [];
    for (const r of this.rules) {
      if (!r.enabled) continue;
      try { compiled.push({ re: new RegExp(r.pattern, "g"), rule: r }); } catch {}
    }
    if (!compiled.length) return;
    for (let y = start; y < end; y++) {
      const line = buf.getLine(y);
      if (!line) continue;
      const text = line.translateToString(true);
      if (!text.trim()) continue;
      // 优先匹配的错误类规则排在前；同一行最多 24 个装饰控制开销
      let count = 0;
      for (const { re, rule } of compiled) {
        re.lastIndex = 0;
        let m: RegExpExecArray | null;
        while ((m = re.exec(text)) !== null && count < 24) {
          const matched = m[0] || m[1];
          if (!matched) { re.lastIndex++; continue; }
          const width = matched.length;
          if (width <= 0) continue;
          const marker = this.term.registerMarker(y - (buf.baseY + buf.cursorY));
          if (!marker) continue;
          const disposable = this.term.registerDecoration({
            marker,
            x: m.index,
            width,
            foregroundColor: rule.color,
            ...(rule.bg ? { backgroundColor: rule.bg } : {}),
          });
          if (disposable) {
            this.markers.push({ id: rule.id, disposable, marker });
            count++;
          }
        }
      }
    }
  }

  dispose(): void {
    this.disposed = true;
    if (this.timer) clearTimeout(this.timer);
    this.clear();
  }
}
