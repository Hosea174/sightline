import React, { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Check, Download, FolderOpen, HardDrive, Image, Loader2, RefreshCw, RotateCcw, Unplug } from 'lucide-react';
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

  return (
    <Dialog open={open} onOpenChange={(next) => { if (!busy) onOpenChange(next); }}>
      <DialogContent className="source-dialog extension-setup-dialog">
        <div className="dialog-title">
          <div>
            <DialogTitle>Setup settings</DialogTitle>
          </div>
        </div>

        <div className="setup-row">
          <div className="setup-row-main">
            <div className="setup-row-title">
              <strong>Chrome extension</strong>
              {extensionState === 'connected' && <span className="setup-status is-ready"><Check size={12} /> Connected</span>}
              {extensionState === 'disconnected' && <span className="setup-status">Disconnected</span>}
              {extensionState === 'missing' && <span className="setup-status">Not added</span>}
            </div>
            {extensionState === 'missing' && (
              <ol className="setup-steps">
                <li>Open <code>chrome://extensions</code> and turn on <strong>Developer mode</strong></li>
                <li>Click <strong>Load unpacked</strong> and select the folder that opens</li>
              </ol>
            )}
          </div>
          <div className="setup-row-actions">
            {extensionState === 'missing' && (
              <Button type="button" size="sm" disabled={busy} onClick={() => void run('open_extension_folder')}>
                <FolderOpen size={14} /> Open folder
              </Button>
            )}
            {extensionState === 'disconnected' && (
              <Button type="button" size="sm" disabled={busy} onClick={() => void run('connect_browser_extension')}>
                Connect
              </Button>
            )}
            {extensionState === 'connected' && (
              <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={() => void run('disconnect_browser_extension')}>
                <Unplug size={14} /> Disconnect
              </Button>
            )}
          </div>
        </div>
        {status && !status.bridgeReady && (
          <p className="setup-warn">Sightline's capture helper is missing. Reinstall Sightline to fix this.</p>
        )}

        <div className="setup-row">
          <div className="setup-row-main">
            <div className="setup-row-title">
              <strong>Media tools</strong>
              {installingTools && <span className="setup-status"><Loader2 size={12} className="setup-spin" /> Installing</span>}
              {!installingTools && toolsReady && <span className="setup-status is-ready"><Check size={12} /> Ready</span>}
              {!installingTools && toolsStatus && !toolsReady && <span className="setup-status">Missing {missingTools.join(', ')}</span>}
            </div>
          </div>
          <div className="setup-row-actions">
            {!installingTools && missingTools.length > 0 && (
              <Button type="button" size="sm" onClick={() => void onInstallMissingTools(missingTools)}>
                <Download size={14} /> Install
              </Button>
            )}
          </div>
        </div>

        <div className="setup-row">
          <div className="setup-row-main">
            <div className="setup-row-title"><strong>Instagram collections</strong></div>
          </div>
          <div className="setup-row-actions">
            <Button type="button" variant="outline" size="sm" disabled={!libraryReady || instagramBusy} onClick={onInstagram}>
              <Image size={14} /> Open
            </Button>
          </div>
        </div>

        <div className="setup-row">
          <div className="setup-row-main">
            <div className="setup-row-title"><strong>Export &amp; restore</strong></div>
          </div>
          <div className="setup-row-actions setup-row-actions-group">
            <Button type="button" variant="outline" size="sm" disabled={!libraryReady || backupBusy} onClick={onExport}>
              <HardDrive size={14} /> Export
            </Button>
            <Button type="button" variant="outline" size="sm" disabled={backupBusy} onClick={onRestore}>
              <RotateCcw size={14} /> Restore
            </Button>
          </div>
        </div>

        {error && <p className="form-error" role="alert">{error}</p>}

        <div className="setup-footer">
          <span className="setup-version">
            {updateStatusMessage || (appVersion ? `Version ${appVersion}` : '')}
          </span>
          <div className="dialog-actions">
            <Button type="button" variant="ghost" size="sm" disabled={checkingUpdates} onClick={() => void onCheckForUpdates()}>
              <RefreshCw size={14} /> {checkingUpdates ? 'Checking...' : 'Check for updates'}
            </Button>
            <Button type="button" onClick={() => onOpenChange(false)}>Done</Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
