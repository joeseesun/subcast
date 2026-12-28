// [INPUT]: 读取订阅名称、别名与分组设置。
// [OUTPUT]: 输出分组顺序和成员变更。
// [POS]: 侧栏与订阅管理共用的纯函数。
// [PROTOCOL]: Update this header on change, then check AGENTS.md
/** The name a subscription list sorts by: the user's custom name when it is not blank, else the original title. */
export function showSortName(title: string, alias?: string): string {
  const custom = alias?.trim();
  return custom || title;
}

/** Subscription lists in display order. The library orders by the original title (NOCASE); a custom name
 *  replaces that title, matched without regard to case, same as SQLite's NOCASE. */
export function sortShowsByName<T extends { title: string; id: string }>(shows: T[], aliases?: Record<string, string>): T[] {
  return [...shows].sort((a, b) => showSortName(a.title, aliases?.[a.id]).localeCompare(
    showSortName(b.title, aliases?.[b.id]),
    undefined,
    { sensitivity: "accent" },
  ));
}

/** A show's group, or nothing when it has none or the group was deleted. */
export function showGroupOf(id: string, showGroups: Record<string, string> | undefined, groups: string[]): string | undefined {
  const name = showGroups?.[id]?.trim();
  return name && groups.includes(name) ? name : undefined;
}

export interface ShowGroup<T> { name: string | undefined; shows: T[] }

/** Ungrouped shows first, then each group in the order the user arranged them. Shows inside a section sort by
 *  their display name. Empty groups stay, so a new group is visible before anything is moved into it. */
export function groupShows<T extends { title: string; id: string }>(
  shows: T[],
  showGroups: Record<string, string> | undefined,
  groups: string[],
  aliases?: Record<string, string>,
): ShowGroup<T>[] {
  const sorted = sortShowsByName(shows, aliases);
  const sections: ShowGroup<T>[] = [{ name: undefined, shows: sorted.filter((s) => !showGroupOf(s.id, showGroups, groups)) }];
  for (const name of groups) sections.push({ name, shows: sorted.filter((s) => showGroupOf(s.id, showGroups, groups) === name) });
  return sections;
}

const cleanGroup = (name: string) => name.trim().slice(0, 40);

/** Adds a group at the end. Refused when the name is blank or already used. */
export function addGroup(groups: string[], rawName: string): string[] | undefined {
  const name = cleanGroup(rawName);
  if (!name || groups.includes(name)) return undefined;
  return [...groups, name];
}

/** Renames a group in place and moves its shows with it. Refused when the new name is blank or already used. */
export function renameGroup(
  groups: string[],
  showGroups: Record<string, string>,
  from: string,
  rawTo: string,
): { groups: string[]; showGroups: Record<string, string> } | undefined {
  const to = cleanGroup(rawTo);
  if (!to || to === from || groups.includes(to) || !groups.includes(from)) return undefined;
  const next: Record<string, string> = {};
  for (const [id, name] of Object.entries(showGroups)) next[id] = name === from ? to : name;
  return { groups: groups.map((g) => (g === from ? to : g)), showGroups: next };
}

/** Deletes a group. Its shows become ungrouped; nothing else is removed. */
export function deleteGroup(groups: string[], showGroups: Record<string, string>, name: string): { groups: string[]; showGroups: Record<string, string> } {
  const next: Record<string, string> = {};
  for (const [id, g] of Object.entries(showGroups)) if (g !== name) next[id] = g;
  return { groups: groups.filter((g) => g !== name), showGroups: next };
}

/** Moves a show into a group, or out of every group when `group` is omitted or unknown. */
export function assignGroup(groups: string[], showGroups: Record<string, string>, showId: string, group: string | undefined): Record<string, string> {
  const next = { ...showGroups };
  const name = group?.trim();
  if (name && groups.includes(name)) next[showId] = name;
  else delete next[showId];
  return next;
}
