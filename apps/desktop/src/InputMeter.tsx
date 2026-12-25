import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";

/** Four 25 ms RMS values per chunk from the same input that reaches ASR. */
export interface InputLevel {
  sessionId: number;
  bars: number[];
  rmsDb: number;
  peakDb: number;
  loudestDb: number;
  audioMs: number;
}

const floor = -96;
const empty: number[] = Array(48).fill(floor);

function describe(level: InputLevel | null, paused: boolean, stalled: boolean) {
  if (paused) return "Input paused";
  if (stalled) return "No audio arriving";
  if (!level) return "Waiting for input";
  if (level.peakDb >= 0) return "Peak near limit";
  if (level.rmsDb <= -90) return "Silent input";
  if (level.rmsDb < -52) return "Quiet input";
  return "Audio received";
}

// Keep meter redraws local. The window stays mounted between sessions.
export function InputMeter({
  sessionId,
  paused,
  initial,
}: {
  sessionId: number;
  paused: boolean;
  initial?: InputLevel | null;
}) {
  const [sample, setSample] = useState(initial ?? null);
  const [bars, setBars] = useState(empty);
  const [stalled, setStalled] = useState(false);

  useEffect(() => {
    if (paused) return;
    let active = true;
    let timeout: number;
    function watch() {
      window.clearTimeout(timeout);
      timeout = window.setTimeout(() => {
        setStalled(true);
        setBars(empty);
      }, 1800);
    }
    watch();
    const subscription = listen<InputLevel>("voxtype://input-level", ({ payload }) => {
      if (!active || payload.sessionId !== sessionId) return;
      watch();
      setStalled(false);
      setSample(payload);
      setBars((history) => history.slice(payload.bars.length).concat(payload.bars));
    });
    void subscription.catch(() => {
      if (active) setStalled(true);
    });
    return () => {
      active = false;
      window.clearTimeout(timeout);
      void subscription.then((off) => off()).catch(() => {});
    };
  }, [sessionId, paused]);

  const db = paused || !sample || stalled ? null : sample.rmsDb;
  const caption = describe(sample, paused, stalled);
  const value = db === null ? "—" : db <= floor ? "−∞" : String(db);
  return (
    <div
      data-tauri-drag-region
      className="input-meter"
      data-tone={paused ? "muted" : stalled || db === null || db < -52 ? "warn" : "normal"}
    >
      <div className="input-wave" aria-hidden="true">
        {bars.map((bar, i) => (
          <i
            key={i}
            className={bar >= -1 ? "input-peak" : undefined}
            style={{ transform: `scaleY(${Math.min(1, Math.max(0.055, (bar + 62) / 55))})` }}
          />
        ))}
      </div>
      <div className="min-w-0">
        <div className="text-xs font-medium">{caption}</div>
        <div className="input-reading">
          <span role="meter" aria-label="Microphone level" aria-valuemin={floor}
            aria-valuemax={0} aria-valuenow={db ?? floor}
            aria-valuetext={db === null ? caption : `${value} dBFS`}>
            {value} dBFS
          </span>
          <span>Peak {paused || !sample || stalled ? "—" : sample.peakDb <= floor ? "−∞" : sample.peakDb}</span>
        </div>
      </div>
    </div>
  );
}
