import type { Provider } from "./api.ts";

/** A fetched model list, saved onto the provider so the per-feature model menus can offer it.
 *  The listener's own model and anything picked earlier stay, even when this reply doesn't include them.
 *  An empty reply changes nothing. */
export function withFetchedModels(provider: Provider, fetched: string[]): Provider {
  const fresh = [...new Set(fetched.map((m) => m.trim()).filter(Boolean))];
  if (!fresh.length) return provider;
  const models = [...new Set([provider.model, ...(provider.models ?? []), ...fresh].filter(Boolean))];
  return { ...provider, models, model: provider.model || fresh[0] };
}
