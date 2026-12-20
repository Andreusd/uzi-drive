import { useCallback, useEffect, useState } from 'react';
import { Check, Copy, HardDrive, Loader2, Lock, LogOut, RefreshCw, Wifi } from 'lucide-react';
import {
  UnauthorizedError,
  cancelDriveOp,
  fetchDrives,
  fetchServerInfo,
  logoutSession,
  powerOffDrive,
  powerOnDrive,
  setStoredToken,
} from './api';
import DriveCards from './components/DriveCards';
import FileExplorer from './components/FileExplorer';
import PinGate from './components/PinGate';
import type { DriveStatus, ServerInfo } from './types';

interface Toast {
  id: number;
  message: string;
  tone: 'info' | 'success' | 'error';
}

export default function App() {
  const [info, setInfo] = useState<ServerInfo | null>(null);
  const [authChecked, setAuthChecked] = useState(false);
  const [authenticated, setAuthenticated] = useState(false);
  const [drives, setDrives] = useState<DriveStatus[]>([]);
  const [selectedDriveId, setSelectedDriveId] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [pendingActions, setPendingActions] = useState<Record<string, boolean>>({});
  const [copiedUrl, setCopiedUrl] = useState(false);
  const [toasts, setToasts] = useState<Toast[]>([]);

  const pushToast = useCallback((message: string, tone: 'info' | 'success' | 'error' = 'info') => {
    const id = Date.now() + Math.random();
    setToasts((prev) => [...prev.slice(-3), { id, message, tone }]);
    setTimeout(() => {
      setToasts((prev) => prev.filter((t) => t.id !== id));
    }, 4000);
  }, []);

  const handleAuthFailure = useCallback(() => {
    setStoredToken(null);
    setAuthenticated(false);
    setDrives([]);
  }, []);

  const checkInfo = useCallback(async () => {
    try {
      const serverInfo = await fetchServerInfo();
      setInfo(serverInfo);
      const isAuthed = !serverInfo.require_pin || Boolean(serverInfo.authenticated);
      setAuthenticated(isAuthed);
      if (!isAuthed) {
        setLoading(false);
      }
    } catch {
      // keep waiting on transient error
    } finally {
      setAuthChecked(true);
    }
  }, []);

  const refreshDrives = useCallback(async () => {
    if (!authenticated) return;
    try {
      const data = await fetchDrives();
      setDrives(data.drives);
      setSelectedDriveId((prev) => {
        if (prev && data.drives.some((d) => d.drive_id === prev)) return prev;
        const mountedExternal = data.drives.find((d) => d.kind !== 'internal' && d.state === 'mounted');
        const mountedAny = data.drives.find((d) => d.state === 'mounted');
        return mountedExternal?.drive_id || mountedAny?.drive_id || data.drives[0]?.drive_id || null;
      });
    } catch (err) {
      if (err instanceof UnauthorizedError) {
        handleAuthFailure();
      }
    } finally {
      setLoading(false);
    }
  }, [authenticated, handleAuthFailure]);

  useEffect(() => {
    void checkInfo();
  }, [checkInfo]);

  useEffect(() => {
    if (!authenticated) return;
    setLoading(true);
    void refreshDrives();
    const timer = setInterval(() => {
      void refreshDrives();
    }, 2000);
    return () => clearInterval(timer);
  }, [authenticated, refreshDrives]);

  const handlePowerOn = async (drive: DriveStatus) => {
    setPendingActions((p) => ({ ...p, [drive.drive_id]: true }));
    try {
      const res = await powerOnDrive(drive.drive_id);
      pushToast(res.message, 'info');
      setSelectedDriveId(drive.drive_id);
      await refreshDrives();
    } catch (err) {
      if (err instanceof UnauthorizedError) {
        handleAuthFailure();
        return;
      }
      pushToast(err instanceof Error ? err.message : 'Failed to turn on drive', 'error');
    } finally {
      setTimeout(() => {
        setPendingActions((p) => ({ ...p, [drive.drive_id]: false }));
      }, 1200);
    }
  };

  const handlePowerOff = async (drive: DriveStatus) => {
    setPendingActions((p) => ({ ...p, [drive.drive_id]: true }));
    try {
      const res = await powerOffDrive(drive.drive_id);
      pushToast(res.message, 'info');
      await refreshDrives();
    } catch (err) {
      if (err instanceof UnauthorizedError) {
        handleAuthFailure();
        return;
      }
      pushToast(err instanceof Error ? err.message : 'Failed to power off drive', 'error');
    } finally {
      setTimeout(() => {
        setPendingActions((p) => ({ ...p, [drive.drive_id]: false }));
      }, 1200);
    }
  };

  const handleCancel = async (drive: DriveStatus) => {
    try {
      const res = await cancelDriveOp(drive.drive_id);
      pushToast(res.message, 'info');
      await refreshDrives();
    } catch (err) {
      if (err instanceof UnauthorizedError) {
        handleAuthFailure();
        return;
      }
      pushToast(err instanceof Error ? err.message : 'Cancel failed', 'error');
    }
  };

  const handleLogout = async () => {
    await logoutSession();
    setAuthenticated(false);
    setDrives([]);
  };

  const copyLanUrl = () => {
    if (!info?.lan_url) return;
    navigator.clipboard?.writeText(info.lan_url).then(() => {
      setCopiedUrl(true);
      setTimeout(() => setCopiedUrl(false), 1800);
    });
  };

  if (!authChecked) {
    return (
      <div className="min-h-screen bg-neutral-950 text-neutral-400 flex items-center justify-center gap-2">
        <Loader2 className="h-5 w-5 animate-spin text-amber-400" />
        Connecting to UziDrive...
      </div>
    );
  }

  if (info?.require_pin && !authenticated) {
    return (
      <PinGate
        info={info}
        onPaired={() => {
          setAuthenticated(true);
          void checkInfo();
        }}
      />
    );
  }

  const selectedDrive = drives.find((d) => d.drive_id === selectedDriveId) || null;
  const externalDrives = drives.filter((d) => d.kind !== 'internal');
  const mountedExternalCount = externalDrives.filter((d) => d.state === 'mounted').length;
  const statusPillText =
    externalDrives.length > 0
      ? `${mountedExternalCount}/${externalDrives.length} External ON`
      : `${drives.filter((d) => d.state === 'mounted').length}/${drives.length} Online`;

  return (
    <div className="min-h-screen bg-neutral-950 text-neutral-100 flex flex-col">
      {/* Top Navbar — matching UziLibrary glassmorphic header */}
      <header className="sticky top-0 z-40 border-b border-neutral-800/80 bg-neutral-950/85 backdrop-blur-xl">
        <div className="mx-auto flex max-w-7xl items-center justify-between gap-3 px-4 sm:px-6 h-15">
          <div className="flex items-center gap-3 min-w-0">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-gradient-to-br from-amber-500 to-orange-600 text-neutral-950 shadow-md shadow-amber-500/20">
              <HardDrive className="h-5 w-5" />
            </div>
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <h1 className="text-base sm:text-lg font-bold tracking-tight text-neutral-100">
                  UziDrive
                </h1>
                <span className="rounded-full bg-neutral-800/90 border border-neutral-700/80 px-2 py-0.5 text-[11px] font-medium text-neutral-300">
                  {statusPillText}
                </span>
              </div>
            </div>
          </div>

          <div className="flex items-center gap-2">
            {info?.lan_url && (
              <button
                type="button"
                onClick={copyLanUrl}
                className="hidden sm:inline-flex items-center gap-2 rounded-xl bg-neutral-900 hover:bg-neutral-800 border border-neutral-800 px-3 py-1.5 text-xs text-neutral-300 font-mono transition-colors cursor-pointer"
                title="Copy LAN address"
              >
                {info.tls ? (
                  <Lock className="h-3.5 w-3.5 text-emerald-400" />
                ) : (
                  <Wifi className="h-3.5 w-3.5 text-emerald-400" />
                )}
                <span>{info.lan_url}</span>
                {copiedUrl ? (
                  <Check className="h-3.5 w-3.5 text-emerald-400" />
                ) : (
                  <Copy className="h-3.5 w-3.5 text-neutral-500" />
                )}
              </button>
            )}
            <button
              type="button"
              onClick={() => void refreshDrives()}
              className="inline-flex items-center gap-1.5 rounded-xl bg-neutral-900 hover:bg-neutral-800 border border-neutral-800 px-3 py-1.5 text-xs font-medium text-neutral-300 transition-colors cursor-pointer"
              title="Refresh drive status"
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span className="hidden sm:inline">Refresh</span>
            </button>
            {info?.require_pin && (
              <button
                type="button"
                onClick={() => void handleLogout()}
                className="inline-flex items-center gap-1.5 rounded-xl bg-neutral-900 hover:bg-neutral-800 border border-neutral-800 px-3 py-1.5 text-xs font-medium text-neutral-400 hover:text-neutral-200 transition-colors cursor-pointer"
                title="Lock session"
              >
                <LogOut className="h-3.5 w-3.5" />
                <span className="hidden sm:inline">Lock</span>
              </button>
            )}
          </div>
        </div>
      </header>

      {/* Main Content */}
      <main className="mx-auto w-full max-w-7xl flex-1 px-4 sm:px-6 py-6 space-y-6">
        {loading ? (
          <div className="flex items-center justify-center py-24 gap-2 text-neutral-400">
            <Loader2 className="h-5 w-5 animate-spin text-amber-400" />
            Connecting to UziDrive...
          </div>
        ) : (
          <>
            <DriveCards
              drives={drives}
              selectedDriveId={selectedDriveId}
              pendingActions={pendingActions}
              onSelectDrive={setSelectedDriveId}
              onPowerOn={handlePowerOn}
              onPowerOff={handlePowerOff}
              onCancel={handleCancel}
            />

            <FileExplorer
              drive={selectedDrive}
              onPowerOn={handlePowerOn}
              onToast={pushToast}
            />
          </>
        )}
      </main>

      {/* Toasts */}
      {toasts.length > 0 && (
        <div className="fixed bottom-4 right-4 z-50 flex flex-col gap-2 max-w-sm">
          {toasts.map((t) => (
            <div
              key={t.id}
              className={`rounded-xl border px-4 py-2.5 text-xs font-medium shadow-xl backdrop-blur-md ${
                t.tone === 'error'
                  ? 'bg-red-950/90 border-red-500/40 text-red-200'
                  : t.tone === 'success'
                    ? 'bg-emerald-950/90 border-emerald-500/40 text-emerald-200'
                    : 'bg-neutral-900/95 border-neutral-700 text-neutral-200'
              }`}
            >
              {t.message}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
