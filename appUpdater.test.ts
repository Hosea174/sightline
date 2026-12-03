import { expect, test, mock } from 'bun:test';
import type { DownloadEvent } from '@tauri-apps/plugin-updater';
import {
  downloadAndInstallUpdate,
  formatUpdateError,
  formatUpdateToastLabel,
  isRetryableUpdateDownloadError,
  type InstallableUpdate,
  type UpdateProgressState,
} from './src/lib/appUpdater';

test('downloads, reports deduplicated progress, installs, and relaunches on first attempt', async () => {
  const events: UpdateProgressState[] = [];
  const download = mock(async (onEvent?: (progress: DownloadEvent) => void) => {
    onEvent?.({ event: 'Started', data: { contentLength: 1000 } });
    // Two tiny chunks that both round to 10% should only emit once
    onEvent?.({ event: 'Progress', data: { chunkLength: 99 } });
    onEvent?.({ event: 'Progress', data: { chunkLength: 2 } });
    onEvent?.({ event: 'Progress', data: { chunkLength: 400 } });
    onEvent?.({ event: 'Progress', data: { chunkLength: 499 } });
    onEvent?.({ event: 'Finished' });
  });
  const install = mock(async () => {});
  const relaunch = mock(async () => {});
  const sleep = mock(async () => {});
  const update: InstallableUpdate = { version: '0.2.0', download, install };

  await downloadAndInstallUpdate(update, {
    onProgress: p => events.push({ ...p }),
    relaunch,
    sleep,
  });

  expect(download).toHaveBeenCalledTimes(1);
  expect(install).toHaveBeenCalledTimes(1);
  expect(relaunch).toHaveBeenCalledTimes(1);
  expect(sleep).not.toHaveBeenCalled();

  const percents = events.filter(e => e.phase === 'downloading').map(e => e.percent);
  expect(percents).toEqual([null, 0, 10, 50, 100, 100]);
  expect(events[events.length - 1]).toEqual({
    phase: 'installing',
    percent: 100,
    downloadedBytes: 1000,
    contentLength: 1000,
    attempt: 1,
    maxAttempts: 3,
  });
});

test('retries transient stream decode failure, resets byte count, and succeeds on attempt 2', async () => {
  const events: UpdateProgressState[] = [];
  const sleeps: number[] = [];
  let call = 0;

  const download = mock(async (onEvent?: (progress: DownloadEvent) => void) => {
    call += 1;
    onEvent?.({ event: 'Started', data: { contentLength: 1000 } });
    if (call === 1) {
      onEvent?.({ event: 'Progress', data: { chunkLength: 600 } });
      throw new Error('error decoding response body');
    }
    onEvent?.({ event: 'Progress', data: { chunkLength: 250 } });
    onEvent?.({ event: 'Progress', data: { chunkLength: 750 } });
    onEvent?.({ event: 'Finished' });
  });
  const install = mock(async () => {});
  const relaunch = mock(async () => {});
  const update: InstallableUpdate = { version: '0.2.0', download, install };

  await downloadAndInstallUpdate(update, {
    maxAttempts: 3,
    retryDelayMs: 1500,
    onProgress: p => events.push({ ...p }),
    relaunch,
    sleep: async ms => {
      sleeps.push(ms);
    },
  });

  expect(download).toHaveBeenCalledTimes(2);
  expect(install).toHaveBeenCalledTimes(1);
  expect(relaunch).toHaveBeenCalledTimes(1);
  expect(sleeps).toEqual([1500]);

  expect(events).toContainEqual({
    phase: 'retrying',
    percent: null,
    downloadedBytes: 0,
    contentLength: null,
    attempt: 2,
    maxAttempts: 3,
  });

  const attempt2Progress = events.filter(e => e.phase === 'downloading' && e.attempt === 2);
  expect(attempt2Progress.map(e => e.downloadedBytes)).toEqual([0, 0, 250, 1000, 1000]);
  expect(attempt2Progress.map(e => e.percent)).toEqual([null, 0, 25, 100, 100]);
  expect(events[events.length - 1]).toEqual({
    phase: 'installing',
    percent: 100,
    downloadedBytes: 1000,
    contentLength: 1000,
    attempt: 2,
    maxAttempts: 3,
  });
});

test('stops after exhausting retries on transient download failures without installing', async () => {
  const sleeps: number[] = [];
  let attempt = 0;
  const download = mock(async () => {
    attempt += 1;
    throw new Error(`error decoding response body (attempt ${attempt})`);
  });
  const install = mock(async () => {});
  const relaunch = mock(async () => {});
  const update: InstallableUpdate = { version: '0.2.0', download, install };

  await expect(
    downloadAndInstallUpdate(update, {
      maxAttempts: 3,
      retryDelayMs: 1500,
      relaunch,
      sleep: async ms => {
        sleeps.push(ms);
      },
    }),
  ).rejects.toThrow('error decoding response body (attempt 3)');

  expect(download).toHaveBeenCalledTimes(3);
  expect(sleeps).toEqual([1500, 3000]);
  expect(install).not.toHaveBeenCalled();
  expect(relaunch).not.toHaveBeenCalled();
});

test('does not retry non-retryable 404 or signature verification errors', async () => {
  for (const message of [
    'Download request failed with status: 404 Not Found',
    'Signature verification failed: invalid minisign signature',
  ]) {
    const download = mock(async () => {
      throw new Error(message);
    });
    const install = mock(async () => {});
    const sleep = mock(async () => {});
    const update: InstallableUpdate = { version: '0.2.0', download, install };

    expect(isRetryableUpdateDownloadError(new Error(message))).toBe(false);
    await expect(downloadAndInstallUpdate(update, { sleep })).rejects.toThrow(message);
    expect(download).toHaveBeenCalledTimes(1);
    expect(sleep).not.toHaveBeenCalled();
    expect(install).not.toHaveBeenCalled();
  }
});

test('does not retry download or install when install() fails', async () => {
  const download = mock(async (onEvent?: (progress: DownloadEvent) => void) => {
    onEvent?.({ event: 'Started', data: { contentLength: 100 } });
    onEvent?.({ event: 'Progress', data: { chunkLength: 100 } });
    onEvent?.({ event: 'Finished' });
  });
  const install = mock(async () => {
    throw new Error('error decoding response body');
  });
  const relaunch = mock(async () => {});
  const sleep = mock(async () => {});
  const update: InstallableUpdate = { version: '0.2.0', download, install };

  await expect(downloadAndInstallUpdate(update, { relaunch, sleep })).rejects.toThrow(
    'error decoding response body',
  );
  expect(download).toHaveBeenCalledTimes(1);
  expect(install).toHaveBeenCalledTimes(1);
  expect(sleep).not.toHaveBeenCalled();
  expect(relaunch).not.toHaveBeenCalled();
});

test('formatUpdateError maps network stream/timeout/request errors and preserves 404/signature errors', () => {
  expect(formatUpdateError('error decoding response body')).toBe(
    'Download was interrupted by a network error. Please try updating again.',
  );
  expect(formatUpdateError(new Error('request or response body error'))).toBe(
    'Download was interrupted by a network error. Please try updating again.',
  );
  expect(formatUpdateError(new Error('operation timed out'))).toBe(
    'The update download timed out. Please try again.',
  );
  expect(formatUpdateError(new Error('error sending request for url (...)'))).toBe(
    'Could not reach the update server. Check your internet connection and try again.',
  );
  expect(formatUpdateError(new Error('Download request failed with status: 404 Not Found'))).toBe(
    'Download request failed with status: 404 Not Found',
  );
  expect(formatUpdateError(new Error('invalid minisign signature'))).toBe(
    'invalid minisign signature',
  );
});

test('formatUpdateToastLabel formats idle, downloading, retrying, and installing states', () => {
  expect(formatUpdateToastLabel('0.2.0', null)).toBe('Update v0.2.0 available');
  expect(
    formatUpdateToastLabel('0.2.0', {
      phase: 'downloading',
      percent: 42,
      downloadedBytes: 420,
      contentLength: 1000,
      attempt: 1,
      maxAttempts: 3,
    }),
  ).toBe('Downloading v0.2.0 (42%)...');
  expect(
    formatUpdateToastLabel('0.2.0', {
      phase: 'downloading',
      percent: null,
      downloadedBytes: 0,
      contentLength: null,
      attempt: 1,
      maxAttempts: 3,
    }),
  ).toBe('Downloading v0.2.0...');
  expect(
    formatUpdateToastLabel('0.2.0', {
      phase: 'downloading',
      percent: null,
      downloadedBytes: Math.round(2.5 * 1024 * 1024),
      contentLength: null,
      attempt: 1,
      maxAttempts: 3,
    }),
  ).toBe('Downloading v0.2.0 (2.5 MB)...');
  expect(
    formatUpdateToastLabel('0.2.0', {
      phase: 'retrying',
      percent: null,
      downloadedBytes: 0,
      contentLength: null,
      attempt: 2,
      maxAttempts: 3,
    }),
  ).toBe('Retrying v0.2.0 (2/3)...');
  expect(
    formatUpdateToastLabel('0.2.0', {
      phase: 'installing',
      percent: 100,
      downloadedBytes: 1000,
      contentLength: 1000,
      attempt: 1,
      maxAttempts: 3,
    }),
  ).toBe('Installing v0.2.0...');
});
