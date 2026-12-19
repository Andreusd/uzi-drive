import { useEffect, useRef, useState } from 'react';
import { HardDrive, KeyRound, Loader2, ShieldCheck } from 'lucide-react';
import { pairWithPin } from '../api';
import type { ServerInfo } from '../types';

interface PinGateProps {
  info: ServerInfo | null;
  onPaired: () => void;
}

export default function PinGate({ info, onPaired }: PinGateProps) {
  const [pin, setPin] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [lockoutSecs, setLockoutSecs] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  useEffect(() => {
    if (lockoutSecs <= 0) return;
    const t = setInterval(() => {
      setLockoutSecs((s) => (s > 1 ? s - 1 : 0));
    }, 1000);
    return () => clearInterval(t);
  }, [lockoutSecs]);

  const submitPin = async (candidate: string) => {
    const digits = candidate.replace(/\D/g, '').slice(0, 6);
    if (digits.length !== 6 || submitting || lockoutSecs > 0) return;
    setSubmitting(true);
    setError(null);
    try {
      const res = await pairWithPin(digits);
      if (res.ok) {
        onPaired();
      } else {
        setPin('');
        if (res.retry_after_secs) {
          setLockoutSecs(res.retry_after_secs);
        }
        setError(res.detail || 'Invalid PIN.');
        inputRef.current?.focus();
      }
    } catch {
      setError('Connection error while verifying PIN.');
    } finally {
      setSubmitting(false);
    }
  };

  const handleChange = (raw: string) => {
    const digits = raw.replace(/\D/g, '').slice(0, 6);
    setPin(digits);
    setError(null);
    if (digits.length === 6) {
      void submitPin(digits);
    }
  };

  return (
    <div className="min-h-screen bg-neutral-950 text-neutral-100 flex items-center justify-center p-4">
      <div className="w-full max-w-sm rounded-2xl border border-neutral-800 bg-neutral-900/90 p-6 sm:p-7 shadow-2xl space-y-6">
        <div className="flex flex-col items-center text-center space-y-3">
          <div className="flex h-13 w-13 items-center justify-center rounded-2xl bg-gradient-to-br from-amber-500 to-orange-600 text-neutral-950 shadow-lg shadow-amber-500/20">
            <HardDrive className="h-7 w-7" />
          </div>
          <div>
            <h1 className="text-xl font-bold tracking-tight text-neutral-100">UziDrive</h1>
            <p className="text-xs text-neutral-400 mt-1 flex items-center justify-center gap-1.5">
              <ShieldCheck className="h-3.5 w-3.5 text-emerald-400" />
              <span>
                {info?.hostname ? `${info.hostname} · ` : ''}
                {info?.tls ? 'HTTPS (TLS)' : 'LAN'} PIN Required
              </span>
            </p>
          </div>
        </div>

        <form
          onSubmit={(e) => {
            e.preventDefault();
            void submitPin(pin);
          }}
          className="space-y-4"
        >
          <div className="space-y-2">
            <label
              htmlFor="uzidrive-pin"
              className="block text-xs font-medium text-neutral-300 text-center"
            >
              Enter the 6-digit pairing PIN
            </label>
            <input
              ref={inputRef}
              id="uzidrive-pin"
              type="password"
              inputMode="numeric"
              pattern="[0-9]*"
              autoComplete="one-time-code"
              maxLength={6}
              value={pin}
              disabled={submitting || lockoutSecs > 0}
              onChange={(e) => handleChange(e.target.value)}
              placeholder="••••••"
              className="w-full rounded-xl border border-neutral-700 bg-neutral-950 px-4 py-3.5 text-center text-2xl font-mono tracking-[0.45em] text-neutral-100 placeholder:text-neutral-600 focus:border-amber-500 focus:outline-none focus:ring-2 focus:ring-amber-500/25 disabled:opacity-50"
            />
          </div>

          {error && (
            <div className="rounded-xl border border-red-500/30 bg-red-950/60 px-3.5 py-2.5 text-xs text-red-200 text-center">
              {lockoutSecs > 0 ? `Too many attempts. Try again in ${lockoutSecs}s.` : error}
            </div>
          )}

          <button
            type="submit"
            disabled={pin.length !== 6 || submitting || lockoutSecs > 0}
            className="w-full inline-flex items-center justify-center gap-2 rounded-xl bg-amber-500 hover:bg-amber-400 disabled:bg-neutral-800 disabled:text-neutral-500 px-4 py-2.5 text-sm font-semibold text-neutral-950 transition-colors cursor-pointer disabled:cursor-not-allowed"
          >
            {submitting ? (
              <>
                <Loader2 className="h-4 w-4 animate-spin" />
                Verifying...
              </>
            ) : (
              <>
                <KeyRound className="h-4 w-4" />
                Unlock UziDrive
              </>
            )}
          </button>
        </form>

        <p className="text-[11px] leading-relaxed text-neutral-500 text-center">
          Find your PIN in the GNOME tray menu or run{' '}
          <code className="rounded bg-neutral-800 px-1.5 py-0.5 font-mono text-neutral-300">
            uzidrive pin
          </code>{' '}
          on the host.
        </p>
      </div>
    </div>
  );
}
