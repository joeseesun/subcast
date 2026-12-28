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
