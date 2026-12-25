import { useEffect, useState } from "react";
import { formatDuration } from "./ui";

// Keep the time display independent of the catalog, device list and transcript.
export function SessionClock({ start, running }: { start: number; running: boolean }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    let timer: number | undefined;
    function sync() {
      window.clearInterval(timer);
      if (document.hidden || !running) return;
      setNow(Date.now());
      timer = window.setInterval(() => setNow(Date.now()), 1000);
    }
    sync();
    document.addEventListener("visibilitychange", sync);
    return () => {
      document.removeEventListener("visibilitychange", sync);
      window.clearInterval(timer);
    };
  }, [start, running]);
  return (
    <span
      role="timer"
      aria-label="Session elapsed time"
      dir="ltr"
      className="font-mono text-xs tabular-nums text-muted"
    >
      {formatDuration(Math.max(0, now - start))}
    </span>
  );
}
