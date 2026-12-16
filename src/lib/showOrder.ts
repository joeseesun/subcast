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
