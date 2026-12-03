import React, { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import {
  AlertTriangle,
  Check,
  Download,
  FolderOpen,
  HardDrive,
  Image,
  Loader2,
  Plug,
  Puzzle,
  RefreshCw,
  RotateCcw,
  Unplug,
  Wrench,
} from 'lucide-react';
import { Button } from './ui/button';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from './ui/dialog';

export type ExtensionSetupStatus = {
  connected: boolean;
  installed: boolean;
  registeredIds: string[];
  extensionDir: string;
  bridgeReady: boolean;
  bridgePath?: string | null;
};

export type RuntimeToolsStatus = {
  ffmpeg: boolean;
  ffprobe: boolean;
  python: boolean;
  galleryDl: boolean;
};

/** True when the extension is not set up or a required media tool is missing. */
export function setupIncomplete(extension: ExtensionSetupStatus | null, tools: RuntimeToolsStatus | null) {
  if (!extension || !tools) return false;
  return !(extension.connected && extension.installed) || !tools.ffmpeg || !tools.python;
}

type Props = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  toolsStatus: RuntimeToolsStatus | null;
  onRefreshTools: () => Promise<RuntimeToolsStatus | null>;
  onInstallMissingTools: (tools: string[]) => Promise<void>;
  installingTools: boolean;
  onCheckForUpdates: () => Promise<void>;
  checkingUpdates: boolean;
  updateStatusMessage: string;
  appVersion: string;
  libraryReady: boolean;
  instagramBusy: boolean;
  backupBusy: boolean;
  onInstagram: () => void;
  onExport: () => void;
  onRestore: () => void;
};

export function ExtensionSetupDialog({
  open,
  onOpenChange,
  toolsStatus,
  onRefreshTools,
  onInstallMissingTools,
  installingTools,
  onCheckForUpdates,
  checkingUpdates,
  updateStatusMessage,
  appVersion,
  libraryReady,
  instagramBusy,
  backupBusy,
  onInstagram,
  onExport,
  onRestore,
}: Props) {
  const [status, setStatus] = useState<ExtensionSetupStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const refreshTools = useRef(onRefreshTools);
  refreshTools.current = onRefreshTools;

  const loadStatus = useCallback(async () => {
    try {
      setStatus(await invoke<ExtensionSetupStatus>('get_extension_setup_status'));
      await refreshTools.current();
    } catch (e) {
      setError(String(e));
    }
  }, []);

  // Pick up the extension as soon as it is loaded in Chrome.
  useEffect(() => {
    if (!open) return;
    setError('');
    void loadStatus();
    const timer = window.setInterval(() => void loadStatus(), 2500);
    return () => window.clearInterval(timer);
  }, [open, loadStatus]);

  const run = async (command: 'open_extension_folder' | 'connect_browser_extension' | 'disconnect_browser_extension') => {
    if (busy) return;
    setBusy(true);
    setError('');
    try {
      const result = await invoke<ExtensionSetupStatus | string>(command);
      if (typeof result !== 'string') setStatus(result);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const missingTools: string[] = [];
  if (toolsStatus && !toolsStatus.ffmpeg) missingTools.push('ffmpeg');
  if (toolsStatus && !toolsStatus.python) missingTools.push('python');
  if (toolsStatus && !toolsStatus.galleryDl) missingTools.push('gallery-dl');
  const toolsReady = !!toolsStatus && missingTools.length === 0;

  const extensionState = !status
    ? null
    : status.connected && status.installed
      ? 'connected'
      : status.installed
        ? 'disconnected'
        : 'missing';

  const extensionDescription = !extensionState
    ? 'Checking browser connection...'
    : extensionState === 'connected'
      ? 'Capture screenshots, videos, and fonts from Chrome.'
      : extensionState === 'disconnected'
        ? 'Installed in Chrome, but the bridge is paused.'
        : 'Load the extension in Chrome to capture pages directly.';

  const toolsDescription = installingTools
    ? 'Downloading and setting up required media tools...'
    : toolsReady
      ? 'FFmpeg, Python, and gallery-dl are installed.'
      : toolsStatus
        ? `Missing ${missingTools.join(', ')}.`
        : 'Checking installed tools...';

  return (
    <Dialog open={open} onOpenChange={(next) => { if (!busy) onOpenChange(next); }}>
      <DialogContent className="source-dialog extension-setup-dialog">
        <div className="settings-header">
          <DialogTitle>Settings</DialogTitle>
          <DialogDescription>Manage capture tools, integrations, and your library.</DialogDescription>
        </div>

        <div className="settings-sections">
          <section className="settings-section" aria-labelledby="settings-setup-heading">
            <h3 id="settings-setup-heading" className="settings-section-label">Setup</h3>
            <div className="settings-group">
              <div className="settings-row">
                <div className="settings-row-head">
                  <div className="settings-row-info">
                    <span className={extensionState === 'connected' ? 'settings-row-icon is-ready' : 'settings-row-icon'} aria-hidden="true">
                      <Puzzle size={16} />
                    </span>
                    <div className="settings-row-copy">
                      <div className="settings-row-title">
                        <strong>Chrome extension</strong>
                        {extensionState === null && <span className="setup-status">Checking...</span>}
                        {extensionState === 'connected' && <span className="setup-status is-ready"><Check size={11} /> Connected</span>}
                        {extensionState === 'disconnected' && <span className="setup-status is-warn">Disconnected</span>}
                        {extensionState === 'missing' && <span className="setup-status is-warn">Not added</span>}
                      </div>
                      <p className="settings-row-desc">{extensionDescription}</p>
                    </div>
                  </div>
                  <div className="settings-row-actions">
                    {extensionState === 'missing' && (
                      <Button type="button" size="sm" className="settings-action" disabled={busy} onClick={() => void run('open_extension_folder')}>
                        <FolderOpen /> Open folder
                      </Button>
                    )}
                    {extensionState === 'disconnected' && (
                      <Button type="button" size="sm" className="settings-action" disabled={busy} onClick={() => void run('connect_browser_extension')}>
                        <Plug /> Connect
                      </Button>
                    )}
                    {extensionState === 'connected' && (
                      <Button type="button" variant="outline" size="sm" className="settings-action is-secondary is-danger-hover" disabled={busy} onClick={() => void run('disconnect_browser_extension')}>
                        <Unplug /> Disconnect
                      </Button>
                    )}
                  </div>
                </div>
                {extensionState === 'missing' && (
                  <div className="settings-steps-panel">
                    <ol className="setup-steps">
                      <li>
                        <span className="setup-step-num" aria-hidden="true">1</span>
                        <span>Open <code>chrome://extensions</code> and turn on <strong>Developer mode</strong>.</span>
                      </li>
                      <li>
                        <span className="setup-step-num" aria-hidden="true">2</span>
                        <span>Click <strong>Load unpacked</strong> and select the folder that opens.</span>
                      </li>
                    </ol>
                  </div>
                )}
                {status && !status.bridgeReady && (
                  <p className="setup-warn" role="alert">
                    <AlertTriangle aria-hidden="true" />
                    <span>Sightline's capture helper is missing. Reinstall Sightline to fix this.</span>
                  </p>
                )}
              </div>

              <div className="settings-row">
                <div className="settings-row-head">
                  <div className="settings-row-info">
                    <span className={!installingTools && toolsReady ? 'settings-row-icon is-ready' : 'settings-row-icon'} aria-hidden="true">
                      <Wrench size={16} />
                    </span>
                    <div className="settings-row-copy">
                      <div className="settings-row-title">
                        <strong>Media tools</strong>
                        {installingTools && <span className="setup-status"><Loader2 size={11} className="setup-spin" /> Installing</span>}
                        {!installingTools && toolsReady && <span className="setup-status is-ready"><Check size={11} /> Ready</span>}
                        {!installingTools && toolsStatus && !toolsReady && <span className="setup-status is-warn">Missing</span>}
                        {!installingTools && !toolsStatus && <span className="setup-status">Checking...</span>}
                      </div>
                      <p className="settings-row-desc">{toolsDescription}</p>
                    </div>
                  </div>
                  {!installingTools && missingTools.length > 0 && (
                    <div className="settings-row-actions">
                      <Button type="button" size="sm" className="settings-action" onClick={() => void onInstallMissingTools(missingTools)}>
                        <Download /> Install
                      </Button>
                    </div>
                  )}
                </div>
              </div>
            </div>
          </section>

          <section className="settings-section" aria-labelledby="settings-library-heading">
            <h3 id="settings-library-heading" className="settings-section-label">Library</h3>
            <div className="settings-group">
              <div className="settings-row">
                <div className="settings-row-head">
                  <div className="settings-row-info">
                    <span className="settings-row-icon" aria-hidden="true">
                      <Image size={16} />
                    </span>
                    <div className="settings-row-copy">
                      <div className="settings-row-title">
                        <strong>Instagram collections</strong>
                      </div>
                      <p className="settings-row-desc">Sync saved Instagram posts from your browser.</p>
                    </div>
                  </div>
                  <div className="settings-row-actions">
                    <Button type="button" variant="outline" size="sm" className="settings-action is-secondary" disabled={!libraryReady || instagramBusy} onClick={onInstagram}>
                      Open
                    </Button>
                  </div>
                </div>
              </div>

              <div className="settings-row">
                <div className="settings-row-head">
                  <div className="settings-row-info">
                    <span className="settings-row-icon" aria-hidden="true">
                      <HardDrive size={16} />
                    </span>
                    <div className="settings-row-copy">
                      <div className="settings-row-title">
                        <strong>Export &amp; restore</strong>
                      </div>
                      <p className="settings-row-desc">Save a zip backup of your library or restore one.</p>
                    </div>
                  </div>
                  <div className="settings-row-actions">
                    <Button type="button" variant="outline" size="sm" className="settings-action is-secondary" disabled={!libraryReady || backupBusy} onClick={onExport}>
                      <Download /> Export
                    </Button>
                    <Button type="button" variant="outline" size="sm" className="settings-action is-secondary" disabled={backupBusy} onClick={onRestore}>
                      <RotateCcw /> Restore
                    </Button>
                  </div>
                </div>
              </div>
            </div>
          </section>
        </div>

        {error && <p className="form-error" role="alert">{error}</p>}
        {updateStatusMessage && <p className="setup-update-note" role="status">{updateStatusMessage}</p>}

        <div className="setup-footer">
          <span className="setup-version">{appVersion ? `Version ${appVersion}` : ''}</span>
          <div className="setup-footer-actions">
            <Button type="button" variant="ghost" size="sm" className="setup-footer-btn" disabled={checkingUpdates} onClick={() => void onCheckForUpdates()}>
              <RefreshCw className={checkingUpdates ? 'setup-spin' : undefined} /> {checkingUpdates ? 'Checking...' : 'Check for updates'}
            </Button>
            <Button type="button" size="sm" className="setup-footer-btn setup-footer-done" onClick={() => onOpenChange(false)}>Done</Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
