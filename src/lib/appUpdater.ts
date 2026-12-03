import type { DownloadEvent, Update } from '@tauri-apps/plugin-updater';

export type UpdateProgressState = {
  phase: 'downloading' | 'retrying' | 'installing';
  percent: number | null;
  downloadedBytes: number;
  contentLength: number | null;
  attempt: number;
  maxAttempts: number;
};

export type InstallableUpdate = Pick<Update, 'version' | 'download' | 'install'>;

export type DownloadAndInstallOptions = {
  maxAttempts?: number;
  retryDelayMs?: number;
  onProgress?: (progress: UpdateProgressState) => void;
  relaunch?: () => Promise<void>;
  sleep?: (ms: number) => Promise<void>;
};

const NON_RETRYABLE_STATUS_RE = /status:\s*4(?!08|29)\d\d/i;
const SIGNATURE_OR_FORMAT_ERROR_RE = /signature|minisign|base64|invalid updater|missing signed version|signed for version/i;
const INTERRUPTED_STREAM_RE = /error decoding response body|request or response body error|unexpected eof|early eof|connection reset|connection closed|connection aborted|broken pipe/i;
const TIMEOUT_ERROR_RE = /timed?\s*out|timeout/i;
const NETWORK_REACHABILITY_RE = /error sending request|dns|failed to lookup|network/i;
const RETRYABLE_DOWNLOAD_ERROR_RE = /error decoding response body|request or response body error|error sending request|timed?\s*out|timeout|connection reset|connection closed|connection aborted|broken pipe|unexpected eof|early eof|status:\s*(?:408|429|5\d\d)|network/i;

function normalizeErrorMessage(error: unknown): string {
  return (error instanceof Error ? error.message : String(error)).trim();
}

/** Returns true when a failed update download looks transient and safe to retry. */
export function isRetryableUpdateDownloadError(error: unknown): boolean {
  const msg = normalizeErrorMessage(error);
  if (NON_RETRYABLE_STATUS_RE.test(msg) || SIGNATURE_OR_FORMAT_ERROR_RE.test(msg)) {
    return false;
  }
  return RETRYABLE_DOWNLOAD_ERROR_RE.test(msg);
}

/** Maps low-level reqwest/updater errors to clear user-facing messages. */
export function formatUpdateError(error: unknown): string {
  const raw = normalizeErrorMessage(error);
  if (INTERRUPTED_STREAM_RE.test(raw)) {
    return 'Download was interrupted by a network error. Please try updating again.';
  }
  if (TIMEOUT_ERROR_RE.test(raw)) {
    return 'The update download timed out. Please try again.';
  }
  if (NETWORK_REACHABILITY_RE.test(raw) && !NON_RETRYABLE_STATUS_RE.test(raw)) {
    return 'Could not reach the update server. Check your internet connection and try again.';
  }
  return raw || 'Unknown update error.';
}

/** Formats the status label shown in the bottom-right update toast. */
export function formatUpdateToastLabel(version: string, progress: UpdateProgressState | null): string {
  if (!progress) return `Update v${version} available`;
  if (progress.phase === 'installing') return `Installing v${version}...`;
  if (progress.phase === 'retrying') {
    return `Retrying v${version} (${progress.attempt}/${progress.maxAttempts})...`;
  }
  if (progress.percent !== null) return `Downloading v${version} (${progress.percent}%)...`;
  if (progress.downloadedBytes > 0) {
    return `Downloading v${version} (${(progress.downloadedBytes / (1024 * 1024)).toFixed(1)} MB)...`;
  }
  return `Downloading v${version}...`;
}

/** Downloads an update with retries on transient stream failures, then installs and relaunches. */
export async function downloadAndInstallUpdate(
  update: InstallableUpdate,
  options: DownloadAndInstallOptions = {},
): Promise<void> {
  const maxAttempts = Math.max(1, options.maxAttempts ?? 3);
  const retryDelayMs = options.retryDelayMs ?? 1500;
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms)));

  let finalDownloadedBytes = 0;
  let finalContentLength: number | null = null;
  let finalAttempt = 1;

  for (let attempt = 1; attempt <= maxAttempts; attempt++) {
    let downloadedBytes = 0;
    let contentLength: number | null = null;
    let lastEmitKey = '';

    options.onProgress?.({
      phase: 'downloading',
      percent: null,
      downloadedBytes: 0,
      contentLength: null,
      attempt,
      maxAttempts,
    });

    try {
      await update.download((event: DownloadEvent) => {
        if (event.event === 'Started') {
          contentLength =
            typeof event.data.contentLength === 'number' && event.data.contentLength > 0
              ? event.data.contentLength
              : null;
          lastEmitKey = contentLength ? 'p:0' : '';
          options.onProgress?.({
            phase: 'downloading',
            percent: contentLength ? 0 : null,
            downloadedBytes,
            contentLength,
            attempt,
            maxAttempts,
          });
        } else if (event.event === 'Progress') {
          downloadedBytes += event.data.chunkLength;
          const percent = contentLength
            ? Math.min(100, Math.round((downloadedBytes / contentLength) * 100))
            : null;
          const key =
            percent !== null ? `p:${percent}` : `mb:${(downloadedBytes / (1024 * 1024)).toFixed(1)}`;
          if (key !== lastEmitKey) {
            lastEmitKey = key;
            options.onProgress?.({
              phase: 'downloading',
              percent,
              downloadedBytes,
              contentLength,
              attempt,
              maxAttempts,
            });
          }
        } else if (event.event === 'Finished') {
          options.onProgress?.({
            phase: 'downloading',
            percent: 100,
            downloadedBytes,
            contentLength,
            attempt,
            maxAttempts,
          });
        }
      });

      finalDownloadedBytes = downloadedBytes;
      finalContentLength = contentLength;
      finalAttempt = attempt;
      break;
    } catch (err) {
      if (attempt < maxAttempts && isRetryableUpdateDownloadError(err)) {
        options.onProgress?.({
          phase: 'retrying',
          percent: null,
          downloadedBytes: 0,
          contentLength: null,
          attempt: attempt + 1,
          maxAttempts,
        });
        await sleep(retryDelayMs * attempt);
        continue;
      }
      throw err;
    }
  }

  options.onProgress?.({
    phase: 'installing',
    percent: 100,
    downloadedBytes: finalDownloadedBytes,
    contentLength: finalContentLength,
    attempt: finalAttempt,
    maxAttempts,
  });

  await update.install();
  if (options.relaunch) {
    await options.relaunch();
  }
}
