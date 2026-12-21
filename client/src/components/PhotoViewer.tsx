import { useCallback, useEffect, useRef, useState } from 'react';
import {
  ChevronLeft,
  ChevronRight,
  Download,
  ExternalLink,
  ImageOff,
  Info,
  Loader2,
  Maximize2,
  RotateCw,
  RefreshCw,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import { formatBytes, formatDate, getDownloadUrl, getStreamUrl } from '../api';
import type { FileEntry } from '../types';

interface PhotoViewerProps {
  driveId: string;
  images: FileEntry[];
  initialIndex: number;
  onClose: () => void;
}

const MIN_SCALE = 1;
const MAX_SCALE = 5;

export default function PhotoViewer({ driveId, images, initialIndex, onClose }: PhotoViewerProps) {
  const [index, setIndex] = useState(() => Math.min(Math.max(0, initialIndex), Math.max(0, images.length - 1)));
  const [scale, setScale] = useState(1);
  const [translate, setTranslate] = useState({ x: 0, y: 0 });
  const [rotation, setRotation] = useState(0);
  const [chromeVisible, setChromeVisible] = useState(true);
  const [showInfo, setShowInfo] = useState(false);

  const [imgStatus, setImgStatus] = useState<'loading' | 'loaded' | 'error'>('loading');
  const [dimensions, setDimensions] = useState<{ width: number; height: number } | null>(null);
  const [retryNonce, setRetryNonce] = useState(0);
  const [swipeOffsetX, setSwipeOffsetX] = useState(0);
  const [isInteracting, setIsInteracting] = useState(false);

  const activeThumbRef = useRef<HTMLButtonElement | null>(null);
  const lastTapRef = useRef<number>(0);
  const tapTimerRef = useRef<number | null>(null);

  // Touch gesture state
  const touchStateRef = useRef<{
    mode: 'none' | 'swipe' | 'pan' | 'pinch';
    startX: number;
    startY: number;
    startTx: number;
    startTy: number;
    startDist: number;
    startScale: number;
    moved: boolean;
  }>({
    mode: 'none',
    startX: 0,
    startY: 0,
    startTx: 0,
    startTy: 0,
    startDist: 0,
    startScale: 1,
    moved: false,
  });

  // Mouse drag state (for panning zoomed image on desktop)
  const mouseDragRef = useRef<{
    dragging: boolean;
    startX: number;
    startY: number;
    startTx: number;
    startTy: number;
    moved: boolean;
  }>({
    dragging: false,
    startX: 0,
    startY: 0,
    startTx: 0,
    startTy: 0,
    moved: false,
  });

  const entry = images[index];
  const hasPrev = index > 0;
  const hasNext = index < images.length - 1;

  const baseStreamUrl = entry ? getStreamUrl(driveId, entry.path) : '';
  const streamUrl = retryNonce > 0 ? `${baseStreamUrl}&_r=${retryNonce}` : baseStreamUrl;
  const downloadUrl = entry ? getDownloadUrl(driveId, entry.path) : '';

  const resetTransform = useCallback(() => {
    setScale(1);
    setTranslate({ x: 0, y: 0 });
    setRotation(0);
    setSwipeOffsetX(0);
  }, []);

  const goToIndex = useCallback(
    (next: number) => {
      if (next < 0 || next >= images.length || next === index) return;
      setIndex(next);
      resetTransform();
      setImgStatus('loading');
      setDimensions(null);
      setRetryNonce(0);
    },
    [images.length, index, resetTransform]
  );

  const goPrev = useCallback(() => {
    if (hasPrev) goToIndex(index - 1);
  }, [hasPrev, goToIndex, index]);

  const goNext = useCallback(() => {
    if (hasNext) goToIndex(index + 1);
  }, [hasNext, goToIndex, index]);

  const zoomBy = useCallback((delta: number) => {
    setScale((prev) => {
      const next = Math.min(MAX_SCALE, Math.max(MIN_SCALE, Number((prev + delta).toFixed(2))));
      if (next <= 1.01) {
        setTranslate({ x: 0, y: 0 });
        return 1;
      }
      return next;
    });
  }, []);

  const toggleDoubleTapZoom = useCallback(() => {
    setScale((prev) => {
      if (prev > 1.05) {
        setTranslate({ x: 0, y: 0 });
        return 1;
      }
      return 2.5;
    });
  }, []);

  // Lock background scroll while viewer is open
  useEffect(() => {
    const prevOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    return () => {
      document.body.style.overflow = prevOverflow;
    };
  }, []);

  // Auto-scroll active thumbnail into view
  useEffect(() => {
    activeThumbRef.current?.scrollIntoView({
      behavior: 'smooth',
      inline: 'center',
      block: 'nearest',
    });
  }, [index, chromeVisible]);

  // Preload adjacent photos for instant swiping
  useEffect(() => {
    const toPreload: number[] = [];
    if (index > 0) toPreload.push(index - 1);
    if (index < images.length - 1) toPreload.push(index + 1);
    toPreload.forEach((i) => {
      const img = new Image();
      img.src = getStreamUrl(driveId, images[i].path);
    });
  }, [driveId, images, index]);

  // Keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        if (showInfo) setShowInfo(false);
        else onClose();
      } else if (e.key === 'ArrowLeft') {
        e.preventDefault();
        goPrev();
      } else if (e.key === 'ArrowRight') {
        e.preventDefault();
        goNext();
      } else if (e.key === '+' || e.key === '=') {
        e.preventDefault();
        zoomBy(0.5);
      } else if (e.key === '-') {
        e.preventDefault();
        zoomBy(-0.5);
      } else if (e.key === '0') {
        e.preventDefault();
        resetTransform();
      } else if (e.key === 'r' || e.key === 'R') {
        e.preventDefault();
        setRotation((r) => (r + 90) % 360);
      } else if (e.key === 'i' || e.key === 'I') {
        e.preventDefault();
        setShowInfo((v) => !v);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [goNext, goPrev, onClose, resetTransform, showInfo, zoomBy]);

  if (!entry) return null;

  const getTouchDistance = (t1: React.Touch, t2: React.Touch) => {
    const dx = t1.clientX - t2.clientX;
    const dy = t1.clientY - t2.clientY;
    return Math.hypot(dx, dy);
  };

  const handleTouchStart = (e: React.TouchEvent) => {
    setIsInteracting(true);
    if (e.touches.length === 2) {
      touchStateRef.current = {
        mode: 'pinch',
        startX: 0,
        startY: 0,
        startTx: translate.x,
        startTy: translate.y,
        startDist: getTouchDistance(e.touches[0], e.touches[1]),
        startScale: scale,
        moved: true,
      };
      return;
    }

    if (e.touches.length === 1) {
      const t = e.touches[0];
      touchStateRef.current = {
        mode: scale > 1.05 ? 'pan' : 'swipe',
        startX: t.clientX,
        startY: t.clientY,
        startTx: translate.x,
        startTy: translate.y,
        startDist: 0,
        startScale: scale,
        moved: false,
      };
    }
  };

  const handleTouchMove = (e: React.TouchEvent) => {
    const ts = touchStateRef.current;
    if (ts.mode === 'pinch' && e.touches.length === 2) {
      const dist = getTouchDistance(e.touches[0], e.touches[1]);
      if (ts.startDist > 0) {
        const nextScale = Math.min(MAX_SCALE, Math.max(MIN_SCALE, ts.startScale * (dist / ts.startDist)));
        setScale(nextScale);
        if (nextScale <= 1.02) {
          setTranslate({ x: 0, y: 0 });
        }
      }
      return;
    }

    if (e.touches.length === 1) {
      const t = e.touches[0];
      const dx = t.clientX - ts.startX;
      const dy = t.clientY - ts.startY;
      if (Math.abs(dx) > 6 || Math.abs(dy) > 6) {
        ts.moved = true;
      }

      if (ts.mode === 'pan') {
        setTranslate({ x: ts.startTx + dx, y: ts.startTy + dy });
      } else if (ts.mode === 'swipe' && Math.abs(dx) > Math.abs(dy)) {
        // Gentle edge resistance if no next/prev photo
        const damped = (dx > 0 && !hasPrev) || (dx < 0 && !hasNext) ? dx * 0.25 : dx;
        setSwipeOffsetX(damped);
      }
    }
  };

  const handleTouchEnd = (e: React.TouchEvent) => {
    const ts = touchStateRef.current;

    if (ts.mode === 'swipe') {
      const threshold = 60;
      if (swipeOffsetX <= -threshold && hasNext) {
        goNext();
      } else if (swipeOffsetX >= threshold && hasPrev) {
        goPrev();
      } else {
        setSwipeOffsetX(0);
      }
    }

    if (ts.mode === 'pinch' && e.touches.length < 2) {
      if (scale <= 1.05) {
        setScale(1);
        setTranslate({ x: 0, y: 0 });
      }
    }

    // Handle tap / double-tap when finger didn't drag
    if (!ts.moved && e.touches.length === 0) {
      const now = Date.now();
      if (now - lastTapRef.current < 260) {
        if (tapTimerRef.current) {
          window.clearTimeout(tapTimerRef.current);
          tapTimerRef.current = null;
        }
        lastTapRef.current = 0;
        toggleDoubleTapZoom();
      } else {
        lastTapRef.current = now;
        tapTimerRef.current = window.setTimeout(() => {
          setChromeVisible((v) => !v);
          tapTimerRef.current = null;
        }, 260);
      }
    }

    if (e.touches.length === 0) {
      touchStateRef.current.mode = 'none';
      setIsInteracting(false);
    }
  };

  const handleMouseDown = (e: React.MouseEvent) => {
    if (e.button !== 0 || scale <= 1.05) return;
    e.preventDefault();
    setIsInteracting(true);
    mouseDragRef.current = {
      dragging: true,
      startX: e.clientX,
      startY: e.clientY,
      startTx: translate.x,
      startTy: translate.y,
      moved: false,
    };
  };

  const handleMouseMove = (e: React.MouseEvent) => {
    const md = mouseDragRef.current;
    if (!md.dragging) return;
    const dx = e.clientX - md.startX;
    const dy = e.clientY - md.startY;
    if (Math.abs(dx) > 4 || Math.abs(dy) > 4) md.moved = true;
    setTranslate({ x: md.startTx + dx, y: md.startTy + dy });
  };

  const handleMouseUp = () => {
    mouseDragRef.current.dragging = false;
    setIsInteracting(false);
  };

  const handleWheel = (e: React.WheelEvent) => {
    zoomBy(e.deltaY < 0 ? 0.35 : -0.35);
  };

  const isTransformed = scale > 1.02 || rotation !== 0;

  return (
    <div
      className="fixed inset-0 z-50 flex flex-col bg-black/96 backdrop-blur-md select-none"
      role="dialog"
      aria-modal="true"
      aria-label={`Photo viewer: ${entry.name}`}
    >
      {/* Top Bar */}
      <header
        className={`absolute top-0 inset-x-0 z-20 flex items-center justify-between gap-2 px-3 sm:px-5 py-3 bg-gradient-to-b from-black/85 via-black/50 to-transparent transition-opacity duration-200 ${
          chromeVisible ? 'opacity-100' : 'opacity-0 pointer-events-none'
        }`}
      >
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2 min-w-0">
            <h3 className="text-sm sm:text-base font-semibold text-white truncate">{entry.name}</h3>
            {images.length > 1 && (
              <span className="shrink-0 rounded-full bg-white/10 border border-white/15 px-2 py-0.5 text-[11px] font-mono text-neutral-200">
                {index + 1} / {images.length}
              </span>
            )}
          </div>
          <p className="text-[11px] sm:text-xs text-neutral-400 truncate">
            {formatBytes(entry.size)}
            {dimensions ? ` • ${dimensions.width} × ${dimensions.height}` : ''}
            {scale > 1.02 ? ` • ${Math.round(scale * 100)}%` : ''}
          </p>
        </div>

        <div className="flex items-center gap-1 sm:gap-1.5 shrink-0">
          {/* Desktop Zoom Controls */}
          <button
            type="button"
            onClick={() => zoomBy(-0.5)}
            disabled={scale <= MIN_SCALE}
            className="hidden sm:inline-flex rounded-xl p-2 text-neutral-300 hover:bg-white/10 hover:text-white disabled:opacity-30 transition-colors cursor-pointer"
            title="Zoom out (-)"
          >
            <ZoomOut className="h-4 w-4" />
          </button>
          <button
            type="button"
            onClick={() => zoomBy(0.5)}
            disabled={scale >= MAX_SCALE}
            className="hidden sm:inline-flex rounded-xl p-2 text-neutral-300 hover:bg-white/10 hover:text-white disabled:opacity-30 transition-colors cursor-pointer"
            title="Zoom in (+)"
          >
            <ZoomIn className="h-4 w-4" />
          </button>
          {isTransformed && (
            <button
              type="button"
              onClick={resetTransform}
              className="rounded-xl p-2 text-amber-300 hover:bg-white/10 transition-colors cursor-pointer"
              title="Reset view (0)"
            >
              <Maximize2 className="h-4 w-4" />
            </button>
          )}
          <button
            type="button"
            onClick={() => setRotation((r) => (r + 90) % 360)}
            className="rounded-xl p-2 text-neutral-300 hover:bg-white/10 hover:text-white transition-colors cursor-pointer"
            title="Rotate 90° (R)"
          >
            <RotateCw className="h-4 w-4" />
          </button>
          <button
            type="button"
            onClick={() => setShowInfo((v) => !v)}
            className={`rounded-xl p-2 transition-colors cursor-pointer ${
              showInfo
                ? 'bg-amber-500/20 text-amber-300'
                : 'text-neutral-300 hover:bg-white/10 hover:text-white'
            }`}
            title="Photo info (I)"
          >
            <Info className="h-4 w-4" />
          </button>
          <a
            href={baseStreamUrl}
            target="_blank"
            rel="noreferrer"
            className="hidden sm:inline-flex rounded-xl p-2 text-neutral-300 hover:bg-white/10 hover:text-white transition-colors"
            title="Open original in new tab"
          >
            <ExternalLink className="h-4 w-4" />
          </a>
          <a
            href={downloadUrl}
            download={entry.name}
            className="inline-flex items-center gap-1.5 rounded-xl bg-amber-500 hover:bg-amber-400 px-3 py-1.5 text-xs font-semibold text-neutral-950 transition-colors"
            title="Download photo"
          >
            <Download className="h-3.5 w-3.5" />
            <span className="hidden sm:inline">Download</span>
          </a>
          <button
            type="button"
            onClick={onClose}
            className="rounded-xl p-2 text-neutral-300 hover:bg-white/10 hover:text-white transition-colors cursor-pointer"
            aria-label="Close photo viewer"
          >
            <X className="h-5 w-5" />
          </button>
        </div>
      </header>

      {/* Main Photo Stage */}
      <div
        className="relative flex-1 flex items-center justify-center overflow-hidden touch-none"
        onTouchStart={handleTouchStart}
        onTouchMove={handleTouchMove}
        onTouchEnd={handleTouchEnd}
        onMouseDown={handleMouseDown}
        onMouseMove={handleMouseMove}
        onMouseUp={handleMouseUp}
        onMouseLeave={handleMouseUp}
        onWheel={handleWheel}
        onDoubleClick={toggleDoubleTapZoom}
        onClick={(e) => {
          if (e.target === e.currentTarget && !mouseDragRef.current.moved) {
            setChromeVisible((v) => !v);
          }
        }}
      >
        {/* Loading Spinner */}
        {imgStatus === 'loading' && (
          <div className="absolute inset-0 flex flex-col items-center justify-center gap-2 text-neutral-400 pointer-events-none">
            <Loader2 className="h-8 w-8 animate-spin text-amber-400" />
            <span className="text-xs">Loading photo...</span>
          </div>
        )}

        {/* Error State */}
        {imgStatus === 'error' ? (
          <div className="flex flex-col items-center justify-center gap-3 p-6 text-center max-w-sm">
            <div className="flex h-14 w-14 items-center justify-center rounded-2xl bg-neutral-900 border border-neutral-800 text-neutral-400">
              <ImageOff className="h-7 w-7" />
            </div>
            <div>
              <p className="text-sm font-medium text-neutral-200">Could not load photo</p>
              <p className="mt-1 text-xs text-neutral-400 break-words">{entry.name}</p>
            </div>
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={() => {
                  setImgStatus('loading');
                  setRetryNonce((n) => n + 1);
                }}
                className="inline-flex items-center gap-1.5 rounded-xl bg-neutral-800 hover:bg-neutral-700 border border-neutral-700 px-3.5 py-2 text-xs font-medium text-neutral-200 cursor-pointer"
              >
                <RefreshCw className="h-3.5 w-3.5" />
                Retry
              </button>
              <a
                href={downloadUrl}
                download={entry.name}
                className="inline-flex items-center gap-1.5 rounded-xl bg-amber-500 hover:bg-amber-400 px-3.5 py-2 text-xs font-semibold text-neutral-950"
              >
                <Download className="h-3.5 w-3.5" />
                Download
              </a>
            </div>
          </div>
        ) : (
          <img
            key={`${entry.path}-${retryNonce}`}
            src={streamUrl}
            alt={entry.name}
            draggable={false}
            onLoad={(e) => {
              const img = e.currentTarget;
              setImgStatus('loaded');
              if (img.naturalWidth && img.naturalHeight) {
                setDimensions({ width: img.naturalWidth, height: img.naturalHeight });
              }
            }}
            onError={() => setImgStatus('error')}
            className={`max-h-[100dvh] max-w-[100vw] object-contain transition-opacity duration-200 ${
              imgStatus === 'loaded' ? 'opacity-100' : 'opacity-0'
            } ${scale > 1.05 ? 'cursor-grab active:cursor-grabbing' : 'cursor-zoom-in'}`}
            style={{
              transform: `translate3d(${translate.x + swipeOffsetX}px, ${translate.y}px, 0) scale(${scale}) rotate(${rotation}deg)`,
              transition: isInteracting
                ? 'none'
                : 'transform 180ms cubic-bezier(0.2, 0.8, 0.2, 1), opacity 200ms ease',
            }}
          />
        )}

        {/* Prev / Next Navigation Buttons */}
        {hasPrev && (
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              goPrev();
            }}
            className={`absolute left-2 sm:left-4 top-1/2 -translate-y-1/2 z-10 flex h-11 w-11 items-center justify-center rounded-full bg-black/55 hover:bg-black/80 border border-white/15 text-white backdrop-blur-md transition-opacity duration-200 cursor-pointer ${
              chromeVisible ? 'opacity-100' : 'opacity-0 pointer-events-none'
            }`}
            aria-label="Previous photo"
          >
            <ChevronLeft className="h-6 w-6" />
          </button>
        )}
        {hasNext && (
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              goNext();
            }}
            className={`absolute right-2 sm:right-4 top-1/2 -translate-y-1/2 z-10 flex h-11 w-11 items-center justify-center rounded-full bg-black/55 hover:bg-black/80 border border-white/15 text-white backdrop-blur-md transition-opacity duration-200 cursor-pointer ${
              chromeVisible ? 'opacity-100' : 'opacity-0 pointer-events-none'
            }`}
            aria-label="Next photo"
          >
            <ChevronRight className="h-6 w-6" />
          </button>
        )}

        {/* Info Overlay Card */}
        {showInfo && (
          <div
            onClick={(e) => e.stopPropagation()}
            className="absolute right-3 sm:right-5 top-16 z-30 w-72 max-w-[calc(100vw-1.5rem)] rounded-2xl bg-neutral-900/95 border border-neutral-700/80 p-4 text-xs shadow-2xl backdrop-blur-xl space-y-2.5"
          >
            <div className="flex items-center justify-between">
              <span className="font-semibold text-neutral-100">Photo Details</span>
              <button
                type="button"
                onClick={() => setShowInfo(false)}
                className="rounded p-0.5 text-neutral-400 hover:text-white cursor-pointer"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
            <dl className="space-y-1.5 text-neutral-300">
              <div className="flex justify-between gap-3">
                <dt className="text-neutral-500">Name</dt>
                <dd className="text-right font-medium truncate">{entry.name}</dd>
              </div>
              <div className="flex justify-between gap-3">
                <dt className="text-neutral-500">Path</dt>
                <dd className="text-right font-mono text-[11px] truncate">/{entry.path}</dd>
              </div>
              {dimensions && (
                <div className="flex justify-between gap-3">
                  <dt className="text-neutral-500">Resolution</dt>
                  <dd className="text-right font-mono">
                    {dimensions.width} × {dimensions.height}
                  </dd>
                </div>
              )}
              <div className="flex justify-between gap-3">
                <dt className="text-neutral-500">Size</dt>
                <dd className="text-right font-mono">{formatBytes(entry.size)}</dd>
              </div>
              <div className="flex justify-between gap-3">
                <dt className="text-neutral-500">Type</dt>
                <dd className="text-right font-mono">{entry.mime_type}</dd>
              </div>
              <div className="flex justify-between gap-3">
                <dt className="text-neutral-500">Modified</dt>
                <dd className="text-right">{formatDate(entry.mtime)}</dd>
              </div>
            </dl>
          </div>
        )}
      </div>

      {/* Bottom Thumbnail Filmstrip (when multiple photos exist in folder) */}
      {images.length > 1 && (
        <div
          className={`absolute bottom-0 inset-x-0 z-20 bg-gradient-to-t from-black/90 via-black/60 to-transparent px-3 pb-3 pt-6 transition-opacity duration-200 ${
            chromeVisible ? 'opacity-100' : 'opacity-0 pointer-events-none'
          }`}
        >
          <div className="mx-auto flex max-w-4xl items-center gap-1.5 overflow-x-auto py-1 px-1">
            {images.map((img, i) => {
              const isActive = i === index;
              return (
                <button
                  key={img.path}
                  ref={isActive ? activeThumbRef : null}
                  type="button"
                  onClick={() => goToIndex(i)}
                  className={`relative h-12 w-12 sm:h-14 sm:w-14 shrink-0 overflow-hidden rounded-lg border-2 transition-all cursor-pointer ${
                    isActive
                      ? 'border-amber-400 scale-105 opacity-100 shadow-lg shadow-amber-500/20'
                      : 'border-transparent opacity-55 hover:opacity-90'
                  }`}
                  title={img.name}
                >
                  <img
                    src={getStreamUrl(driveId, img.path)}
                    alt={img.name}
                    loading="lazy"
                    className="h-full w-full object-cover bg-neutral-900"
                  />
                </button>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}
