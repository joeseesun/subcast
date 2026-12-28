// [INPUT]: 读取服务商配置和在线模型列表。
// [OUTPUT]: 合并去重，保留当前模型和手填项。
// [POS]: 设置页保存模型时调用的纯函数。
// [PROTOCOL]: Update this header on change, then check AGENTS.md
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
