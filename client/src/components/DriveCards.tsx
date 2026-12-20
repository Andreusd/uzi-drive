import {
  AlertTriangle,
  Eye,
  FolderOpen,
  HardDrive,
  Laptop,
  Loader2,
  Lock,
  Power,
  XCircle,
} from 'lucide-react';
import { formatGigabytes } from '../api';
import type { DriveStatus } from '../types';

interface DriveCardsProps {
  drives: DriveStatus[];
  selectedDriveId: string | null;
  pendingActions: Record<string, boolean>;
  onSelectDrive: (driveId: string) => void;
  onPowerOn: (drive: DriveStatus) => void;
  onPowerOff: (drive: DriveStatus) => void;
  onCancel: (drive: DriveStatus) => void;
}

export default function DriveCards({
  drives,
  selectedDriveId,
  pendingActions,
  onSelectDrive,
  onPowerOn,
  onPowerOff,
  onCancel,
}: DriveCardsProps) {
  const gridCols = drives.length >= 3 ? 'grid-cols-1 md:grid-cols-2 lg:grid-cols-3' : 'grid-cols-1 md:grid-cols-2';

  return (
    <section className={`grid ${gridCols} gap-4`}>
      {drives.map((drive) => {
        const isSelected = selectedDriveId === drive.drive_id;
        const isInternal = drive.kind === 'internal';
        const isReadOnly = Boolean(drive.read_only);
        const op = drive.operation;
        const isWaitingBusy = op?.action === 'waiting_busy';
        const isTransitioning = Boolean(op && !isWaitingBusy) || Boolean(pendingActions[drive.drive_id]);
        const isMounted = drive.state === 'mounted';
        const isLocked = drive.state === 'locked' || drive.state === 'unlocked';
        const isStale = drive.state === 'stale';
        const isOff = !isInternal && (drive.state === 'off' || drive.state === 'disconnected');

        const usedPct =
          drive.total_gb && drive.used_gb !== null
            ? Math.min(100, Math.max(0, Math.round((drive.used_gb / drive.total_gb) * 100)))
            : 0;

        let badgeClass = 'bg-neutral-800/90 text-neutral-400 border-neutral-700/80';
        let badgeDot = 'bg-neutral-500';
        let badgeText = drive.state === 'disconnected' ? 'Unplugged' : 'OFF';

        if (isInternal) {
          if (isMounted) {
            badgeClass = 'bg-sky-500/15 text-sky-300 border-sky-500/30';
            badgeDot = 'bg-sky-400';
            badgeText = 'Internal';
          } else {
            badgeClass = 'bg-red-500/15 text-red-300 border-red-500/30';
            badgeDot = 'bg-red-400';
            badgeText = 'Unavailable';
          }
        } else if (isWaitingBusy) {
          badgeClass = 'bg-amber-500/15 text-amber-300 border-amber-500/30';
          badgeDot = 'bg-amber-400 animate-pulse';
          badgeText = 'Waiting (Busy)';
        } else if (isTransitioning) {
          badgeClass = 'bg-sky-500/15 text-sky-300 border-sky-500/30';
          badgeDot = 'bg-sky-400 animate-pulse';
          badgeText = op?.message || 'Working...';
        } else if (isMounted) {
          badgeClass = 'bg-emerald-500/15 text-emerald-300 border-emerald-500/30';
          badgeDot = 'bg-emerald-400';
          badgeText = 'ON & Mounted';
        } else if (isLocked) {
          badgeClass = 'bg-amber-500/15 text-amber-300 border-amber-500/30';
          badgeDot = 'bg-amber-400';
          badgeText = 'Locked';
        } else if (isStale) {
          badgeClass = 'bg-red-500/15 text-red-300 border-red-500/30';
          badgeDot = 'bg-red-400';
          badgeText = 'Stale Mount';
        }

        return (
          <div
            key={drive.drive_id}
            onClick={() => onSelectDrive(drive.drive_id)}
            className={`group relative rounded-2xl border p-5 transition-all duration-200 cursor-pointer ${
              isSelected
                ? 'bg-neutral-900/95 border-amber-500/50 shadow-lg shadow-amber-500/5 ring-1 ring-amber-500/20'
                : 'bg-neutral-900/60 border-neutral-800/90 hover:border-neutral-700 hover:bg-neutral-900/80'
            }`}
          >
            {/* Header Row */}
            <div className="flex items-start justify-between gap-3">
              <div className="flex items-center gap-3.5 min-w-0">
                <div
                  className={`flex h-11 w-11 shrink-0 items-center justify-center rounded-xl border transition-colors ${
                    isInternal
                      ? 'bg-sky-500/10 border-sky-500/30 text-sky-400'
                      : isMounted
                        ? 'bg-emerald-500/10 border-emerald-500/30 text-emerald-400'
                        : isTransitioning || isWaitingBusy
                          ? 'bg-sky-500/10 border-sky-500/30 text-sky-400'
                          : isLocked
                            ? 'bg-amber-500/10 border-amber-500/30 text-amber-400'
                            : 'bg-neutral-800/80 border-neutral-700/60 text-neutral-500'
                  }`}
                >
                  {isInternal ? (
                    <Laptop className="h-5 w-5" />
                  ) : isTransitioning ? (
                    <Loader2 className="h-5 w-5 animate-spin" />
                  ) : isLocked ? (
                    <Lock className="h-5 w-5" />
                  ) : (
                    <HardDrive className="h-5 w-5" />
                  )}
                </div>

                <div className="min-w-0">
                  <div className="flex items-center gap-2 flex-wrap">
                    <h2 className="text-base font-semibold text-neutral-100 truncate">
                      {drive.name}
                    </h2>
                    <span
                      className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-xs font-medium ${badgeClass}`}
                    >
                      <span className={`h-1.5 w-1.5 rounded-full ${badgeDot}`} />
                      {badgeText}
                    </span>
                  </div>
                  <p className="mt-0.5 text-xs text-neutral-400 truncate font-mono">
                    {isMounted || isInternal
                      ? drive.mountpoint
                      : `ID: ${drive.drive_id} • USB port ${drive.port_disabled ? 'disabled' : 'enabled'}`}
                  </p>
                </div>
              </div>

              {/* Action Buttons (external drives only; read-only pill for internal) */}
              <div className="flex items-center gap-2 shrink-0" onClick={(e) => e.stopPropagation()}>
                {isInternal ? (
                  isReadOnly ? (
                    <span
                      className="inline-flex items-center gap-1.5 rounded-xl bg-neutral-800/80 border border-neutral-700/80 px-2.5 py-1.5 text-[11px] font-medium text-neutral-300"
                      title="Read-only access"
                    >
                      <Eye className="h-3.5 w-3.5 text-sky-400" />
                      Read-only
                    </span>
                  ) : null
                ) : isWaitingBusy ? (
                  <button
                    type="button"
                    onClick={() => onCancel(drive)}
                    className="inline-flex items-center gap-1.5 rounded-xl bg-red-500/15 hover:bg-red-500/25 border border-red-500/30 px-3.5 py-2 text-xs font-semibold text-red-300 transition-colors cursor-pointer"
                  >
                    <XCircle className="h-4 w-4" />
                    Cancel
                  </button>
                ) : isMounted || isStale ? (
                  <button
                    type="button"
                    disabled={isTransitioning}
                    onClick={() => onPowerOff(drive)}
                    className="inline-flex items-center gap-1.5 rounded-xl bg-neutral-800 hover:bg-red-500/20 hover:text-red-300 hover:border-red-500/40 border border-neutral-700 px-3.5 py-2 text-xs font-semibold text-neutral-200 transition-colors disabled:opacity-50 cursor-pointer"
                  >
                    <Power className="h-3.5 w-3.5" />
                    Power OFF
                  </button>
                ) : (
                  <button
                    type="button"
                    disabled={isTransitioning}
                    onClick={() => onPowerOn(drive)}
                    className="inline-flex items-center gap-1.5 rounded-xl bg-amber-500 hover:bg-amber-400 text-neutral-950 px-3.5 py-2 text-xs font-semibold shadow-sm shadow-amber-500/20 transition-colors disabled:opacity-50 cursor-pointer"
                  >
                    {isTransitioning ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <Power className="h-3.5 w-3.5" />
                    )}
                    {isLocked ? 'Unlock' : 'Turn ON'}
                  </button>
                )}
              </div>
            </div>

            {/* Storage Bar (when mounted) */}
            {isMounted && drive.total_gb !== null && (
              <div className="mt-4">
                <div className="flex items-center justify-between text-xs text-neutral-400 mb-1.5">
                  <span>
                    <span className="text-neutral-200 font-medium">{formatGigabytes(drive.used_gb)}</span> used
                    {' '}of {formatGigabytes(drive.total_gb)}
                  </span>
                  <span className="text-emerald-400 font-medium">
                    {formatGigabytes(drive.free_gb)} free ({100 - usedPct}%)
                  </span>
                </div>
                <div className="h-2 w-full overflow-hidden rounded-full bg-neutral-800">
                  <div
                    className={`h-full rounded-full transition-all duration-500 ${
                      usedPct > 90 ? 'bg-red-500' : usedPct > 75 ? 'bg-amber-500' : 'bg-emerald-500'
                    }`}
                    style={{ width: `${usedPct}%` }}
                  />
                </div>
              </div>
            )}

            {/* Off state hint */}
            {isOff && !isTransitioning && (
              <div className="mt-4 flex items-center justify-between text-xs text-neutral-500">
                <span>Spun down &amp; USB port disabled to extend lifespan</span>
                {isSelected && <span className="text-amber-400/80 font-medium">Selected</span>}
              </div>
            )}

            {/* Busy warning banner */}
            {((isMounted && drive.busy_processes.length > 0) || isWaitingBusy) && (
              <div className="mt-3 flex items-center gap-2 rounded-xl bg-amber-500/10 border border-amber-500/25 px-3 py-2 text-xs text-amber-200">
                <AlertTriangle className="h-4 w-4 shrink-0 text-amber-400" />
                <span className="truncate">
                  {isWaitingBusy
                    ? `${op?.message} — close app to finish powering off`
                    : `In use by: ${Array.from(new Set(drive.busy_processes.map((b) => b.label))).join(', ')}`}
                </span>
              </div>
            )}

            {/* Footer indicator when mounted */}
            {isMounted && (
              <div className="mt-3 flex items-center justify-between text-xs text-neutral-500">
                <span className="inline-flex items-center gap-1.5">
                  <FolderOpen className="h-3.5 w-3.5" />
                  {isSelected ? 'Browsing files below' : 'Click card to browse files'}
                </span>
                {drive.disk_device && <span className="font-mono text-neutral-600">{drive.disk_device}</span>}
              </div>
            )}
          </div>
        );
      })}
    </section>
  );
}
