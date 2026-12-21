import { useCallback, useEffect, useState } from 'react';
import { Check, Copy, Loader2, Lock, RefreshCw, Wifi } from 'lucide-react';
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
  const [connected, setConnected] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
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

  const refreshDrives = useCallback(async (manual = false) => {
    if (!authenticated) return;
    if (manual) setRefreshing(true);
    try {
      const data = await fetchDrives();
      setConnected(true);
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
      } else {
        setConnected(false);
      }
    } finally {
      setLoading(false);
      if (manual) setRefreshing(false);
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
  const statusSummary =
    externalDrives.length > 0
      ? `${mountedExternalCount}/${externalDrives.length} External ON`
      : `${drives.filter((d) => d.state === 'mounted').length}/${drives.length} Online`;

  const hasStale = drives.some((d) => d.state === 'stale');
  const hasActiveOp = drives.some((d) => Boolean(d.operation));
  const dotClass = !connected || hasStale
    ? 'bg-red-500 shadow-[0_0_8px_rgba(239,68,68,0.7)]'
    : hasActiveOp
      ? 'bg-amber-400 shadow-[0_0_8px_rgba(245,158,11,0.75)] animate-pulse'
      : 'bg-emerald-500 shadow-[0_0_8px_rgba(34,197,94,0.7)]';
  const dotTitle = !connected
    ? 'Disconnected'
    : hasStale
      ? 'Stale mount detected'
      : hasActiveOp
        ? 'Drive operation in progress'
        : 'Connected';

  const brandSub = loading
    ? 'Connecting…'
    : !connected
      ? 'Reconnecting…'
      : [info?.hostname || info?.lan_ip, statusSummary].filter(Boolean).join(' · ');

  return (
    <div className="min-h-screen bg-neutral-950 text-neutral-100 flex flex-col">
      {/* Top Navbar — unified Uzi suite topbar */}
      <header className="sticky top-0 z-40 border-b border-neutral-700 bg-neutral-950/95 backdrop-blur-md">
        <div className="mx-auto flex max-w-7xl items-center justify-between gap-2.5 px-3.5 sm:px-6 pt-[max(10px,env(safe-area-inset-top))] pb-[10px]">
          <div className="flex items-center gap-2.5 min-w-0">
            <img
              src="/favicon.svg"
              alt="UziDrive"
              className="h-7 w-7 sm:h-8 sm:w-8 shrink-0 rounded-lg shadow-sm"
            />
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <h1 className="text-[15px] sm:text-base font-bold tracking-[0.2px] text-neutral-100 leading-tight truncate">
                  UziDrive
                </h1>
                <span
                  className={`inline-block h-[9px] w-[9px] rounded-full shrink-0 transition-colors ${dotClass}`}
                  title={dotTitle}
                />
              </div>
              <p className="text-[11px] text-neutral-400 leading-tight truncate mt-0.5">
                {brandSub}
              </p>
            </div>
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            {info?.lan_url && (
              <button
                type="button"
                onClick={copyLanUrl}
                className="hidden sm:inline-flex items-center gap-1.5 rounded-[10px] bg-neutral-900 hover:bg-neutral-800 border border-neutral-700 px-2.5 py-1.5 text-xs text-neutral-300 font-mono transition-colors cursor-pointer"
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
              onClick={() => void refreshDrives(true)}
              className="inline-flex h-8 items-center justify-center rounded-[10px] bg-neutral-900 hover:bg-neutral-800 border border-neutral-700 px-2.5 text-neutral-100 transition-colors cursor-pointer"
              title="Refresh"
              aria-label="Refresh"
            >
              <RefreshCw className={`h-[15px] w-[15px] ${refreshing ? 'animate-spin text-amber-400' : ''}`} />
            </button>
            {info?.require_pin && (
              <button
                type="button"
                onClick={() => void handleLogout()}
                className="inline-flex h-8 items-center justify-center rounded-[10px] bg-neutral-900 hover:bg-neutral-800 border border-neutral-700 px-2.5 text-neutral-100 hover:text-amber-300 transition-colors cursor-pointer"
                title="Lock"
                aria-label="Lock"
              >
                <Lock className="h-[15px] w-[15px]" />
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
