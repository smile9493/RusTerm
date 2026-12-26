import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import path from "node:path";
import { sanitizeWorkspace, type WorkspacePreset } from "./shared";

export class WorkspacePresetStore {
  private file: string;

  constructor(userDataDir: string) {
    this.file = path.join(userDataDir, "workspace-presets.json");
  }

  list(): WorkspacePreset[] {
    try {
      const raw = JSON.parse(readFileSync(this.file, "utf8")) as unknown;
      if (!Array.isArray(raw)) return [];
      const out: WorkspacePreset[] = [];
      for (const item of raw) {
        if (!item || typeof item !== "object") continue;
        const r = item as Record<string, unknown>;
        if (typeof r.id !== "string" || typeof r.name !== "string") continue;
        out.push({
          id: r.id,
          name: r.name,
          createdAt: typeof r.createdAt === "string" ? r.createdAt : new Date().toISOString(),
          workspace: sanitizeWorkspace(r.workspace),
        });
      }
      return out;
    } catch {
      return [];
    }
  }

  private write(list: WorkspacePreset[]): void {
    mkdirSync(path.dirname(this.file), { recursive: true });
    const tmp = `${this.file}.tmp`;
    writeFileSync(tmp, JSON.stringify(list, null, 2), "utf8");
    renameSync(tmp, this.file);
  }

  save(input: { id?: string; name: string; workspace: unknown }): WorkspacePreset[] {
    const name = input.name.trim().slice(0, 60);
    if (!name) throw new Error("模板名称不能为空");
    const list = this.list();
    if (input.id) {
      const p = list.find((x) => x.id === input.id);
      if (!p) throw new Error("模板不存在");
      p.name = name;
      p.workspace = sanitizeWorkspace(input.workspace);
    } else {
      list.push({
        id: randomUUID(),
        name,
        createdAt: new Date().toISOString(),
        workspace: sanitizeWorkspace(input.workspace),
      });
    }
    this.write(list);
    return list;
  }

  delete(id: string): WorkspacePreset[] {
    this.write(this.list().filter((x) => x.id !== id));
    return this.list();
  }
}
