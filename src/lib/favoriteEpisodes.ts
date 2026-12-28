// [INPUT]: 读取收藏引用和单集查询函数。
// [OUTPUT]: 按原顺序返回可用、缺失或错误状态。
// [POS]: 收藏查询去重与并发失效控制。
// [PROTOCOL]: Update this header on change, then check AGENTS.md
import type { Episode } from "./api.ts";

/** A favorite reference is intentionally smaller than an Episode: it can survive a sync without metadata. */
export interface FavoriteReference { id: string; at: number }
export type FavoriteResolution =
  | { favorite: FavoriteReference; status: "ready"; episode: Episode }
  | { favorite: FavoriteReference; status: "missing" }
  | { favorite: FavoriteReference; status: "error" };

/** Preserve every saved row and share concurrent lookups across refreshes and retries. */
export function createFavoriteLookup(
  fetchEpisode: (id: string) => Promise<Episode | null>,
  cache: ReadonlyMap<string, Episode>,
  remember: (episodes: Episode[]) => void,
) {
  const pending = new Map<string, Promise<Episode | null>>();
  let generation = 0;

  async function lookup(id: string) {
    const cached = cache.get(id);
    if (cached) return cached;
    const existing = pending.get(id);
    if (existing) return existing;
    const request = fetchEpisode(id);
    pending.set(id, request);
    try {
      const episode = await request;
      // A lookup started before sync must never overwrite freshly imported data.
      if (episode && pending.get(id) === request) remember([episode]);
      return episode;
    } finally {
      if (pending.get(id) === request) pending.delete(id);
    }
  }

  async function resolve(favorites: readonly FavoriteReference[]): Promise<FavoriteResolution[]> {
    const start = generation;
    const rows = await Promise.all(favorites.map(async (favorite): Promise<FavoriteResolution> => {
      try {
        const episode = await lookup(favorite.id);
        return episode ? { favorite, status: "ready", episode } : { favorite, status: "missing" };
      } catch {
        return { favorite, status: "error" };
      }
    }));
    return start === generation ? rows : resolve(favorites);
  }

  function invalidate() {
    generation++;
    pending.clear();
  }

  return { resolve, invalidate };
}
