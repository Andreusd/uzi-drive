import { useEffect, useState } from 'react';
import { Download, ExternalLink, FileText, Loader2, X } from 'lucide-react';
import { formatBytes, getDownloadUrl, getStreamUrl } from '../api';
import type { FileEntry } from '../types';

interface PreviewModalProps {
  driveId: string;
  entry: FileEntry;
  onClose: () => void;
}

export default function PreviewModal({ driveId, entry, onClose }: PreviewModalProps) {
  const streamUrl = getStreamUrl(driveId, entry.path);
  const downloadUrl = getDownloadUrl(driveId, entry.path);
  const [textContent, setTextContent] = useState<string | null>(null);
  const [textLoading, setTextLoading] = useState(false);
  const [textError, setTextError] = useState<string | null>(null);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [onClose]);

  useEffect(() => {
    if (entry.category !== 'text') return;
    let cancelled = false;
    setTextLoading(true);
    setTextError(null);

    if (entry.size > 2 * 1024 * 1024) {
      setTextError('File is larger than 2 MB. Download it to inspect locally.');
      setTextLoading(false);
      return;
    }

    fetch(streamUrl)
      .then((res) => {
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return res.text();
      })
      .then((txt) => {
        if (!cancelled) setTextContent(txt);
      })
      .catch((err) => {
        if (!cancelled) setTextError(err instanceof Error ? err.message : 'Failed to load file');
      })
      .finally(() => {
        if (!cancelled) setTextLoading(false);
      });

    return () => {
      cancelled = true;
    };
  }, [entry, streamUrl]);

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/80 backdrop-blur-md p-3 sm:p-6"
      onClick={onClose}
    >
      <div
        className="flex flex-col w-full max-w-5xl max-h-[92vh] rounded-2xl bg-neutral-900 border border-neutral-800 shadow-2xl overflow-hidden"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Top Bar */}
        <div className="flex items-center justify-between gap-3 px-4 py-3 border-b border-neutral-800 bg-neutral-950/70">
          <div className="min-w-0">
            <h3 className="text-sm font-semibold text-neutral-100 truncate">{entry.name}</h3>
            <p className="text-xs text-neutral-400">
              {formatBytes(entry.size)} • {entry.mime_type}
            </p>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            <a
              href={streamUrl}
              target="_blank"
              rel="noreferrer"
              className="inline-flex items-center gap-1.5 rounded-lg bg-neutral-800 hover:bg-neutral-700 px-3 py-1.5 text-xs font-medium text-neutral-200 transition-colors"
            >
              <ExternalLink className="h-3.5 w-3.5" />
              <span className="hidden sm:inline">Open Raw</span>
            </a>
            <a
              href={downloadUrl}
              download={entry.name}
              className="inline-flex items-center gap-1.5 rounded-lg bg-amber-500 hover:bg-amber-400 px-3 py-1.5 text-xs font-semibold text-neutral-950 transition-colors"
            >
              <Download className="h-3.5 w-3.5" />
              Download
            </a>
            <button
              type="button"
              onClick={onClose}
              className="rounded-lg p-1.5 text-neutral-400 hover:bg-neutral-800 hover:text-neutral-100 transition-colors cursor-pointer"
              aria-label="Close preview"
            >
              <X className="h-5 w-5" />
            </button>
          </div>
        </div>

        {/* Preview Stage */}
        <div className="flex-1 overflow-auto flex items-center justify-center bg-neutral-950 p-4 min-h-[280px]">
          {entry.category === 'image' && (
            <img
              src={streamUrl}
              alt={entry.name}
              className="max-h-[78vh] max-w-full rounded-lg object-contain shadow-lg"
            />
          )}

          {entry.category === 'video' && (
            <video
              src={streamUrl}
              controls
              autoPlay
              className="max-h-[78vh] w-full rounded-lg bg-black shadow-lg"
            />
          )}

          {entry.category === 'audio' && (
            <div className="w-full max-w-lg rounded-2xl bg-neutral-900 border border-neutral-800 p-6 text-center">
              <p className="text-sm font-medium text-neutral-200 mb-4 truncate">{entry.name}</p>
              <audio src={streamUrl} controls autoPlay className="w-full" />
            </div>
          )}

          {entry.category === 'pdf' && (
            <iframe
              src={streamUrl}
              title={entry.name}
              className="w-full h-[78vh] rounded-lg border border-neutral-800 bg-white"
            />
          )}

          {entry.category === 'text' && (
            <div className="w-full h-full max-h-[75vh] overflow-auto rounded-xl bg-neutral-900 border border-neutral-800 p-4">
              {textLoading ? (
                <div className="flex items-center justify-center py-12 text-neutral-400 gap-2">
                  <Loader2 className="h-5 w-5 animate-spin" /> Loading text...
                </div>
              ) : textError ? (
                <div className="text-center py-8 text-sm text-amber-300">{textError}</div>
              ) : (
                <pre className="text-xs sm:text-sm font-mono text-neutral-200 whitespace-pre-wrap break-words leading-relaxed">
                  {textContent}
                </pre>
              )}
            </div>
          )}

          {!['image', 'video', 'audio', 'pdf', 'text'].includes(entry.category) && (
            <div className="text-center py-10 space-y-4">
              <FileText className="h-12 w-12 mx-auto text-neutral-600" />
              <p className="text-sm text-neutral-400">
                Inline preview is not available for <span className="font-mono text-neutral-200">{entry.extension || 'this file'}</span>.
              </p>
              <a
                href={downloadUrl}
                download={entry.name}
                className="inline-flex items-center gap-2 rounded-xl bg-amber-500 hover:bg-amber-400 px-4 py-2 text-sm font-semibold text-neutral-950 transition-colors"
              >
                <Download className="h-4 w-4" /> Download File
              </a>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
