// [INPUT]: 读取订阅、内容和单集变化计数。
// [OUTPUT]: 决定视图刷新及缓存失效范围。
// [POS]: 同步状态使用的纯函数。
// [PROTOCOL]: Update this header on change, then check AGENTS.md
export interface SyncRevisionInput {
  blobsChanged: boolean;
  showsChanged: boolean;
  results: readonly { updatedEpisodes: number }[];
}

/** Whether a successful sync can make an already-mounted episode view resolve new metadata. */
export function syncViewChanges(report: SyncRevisionInput) {
  const episodes = report.showsChanged || report.results.some((result) => result.updatedEpisodes > 0);
  return { episodes, refresh: episodes || report.blobsChanged };
}
