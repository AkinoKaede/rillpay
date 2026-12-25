import { useEffect, useEffectEvent, useState } from "react";
import { date } from "@/i18n";

export function Countdown({
  until,
  done,
}: {
  until: string;
  done: () => void;
}) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);
  const seconds = Math.max(0, Math.ceil((Date.parse(until) - now) / 1000));
  const over = seconds === 0;
  const finish = useEffectEvent(done);
  useEffect(() => {
    if (over) finish();
  }, [over]);
  const pad = (value: number) => String(value).padStart(2, "0");
  return (
    <time dateTime={until} title={date(until)}>
      {Math.floor(seconds / 3600)}:{pad(Math.floor(seconds / 60) % 60)}:
      {pad(seconds % 60)}
    </time>
  );
}
