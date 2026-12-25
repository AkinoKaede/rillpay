import { useEffect, useRef, useState, type ReactNode } from "react";

// Keyboard users can only scroll an area that takes focus, but an area
// without overflow should not add a stop to the Tab order.
export function ScrollArea({
  label,
  className,
  children,
}: {
  label: string;
  className: string;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [scrolls, setScrolls] = useState(false);
  useEffect(() => {
    const area = ref.current;
    if (!area) return;
    const observer = new ResizeObserver(() =>
      setScrolls(
        area.scrollWidth > area.clientWidth ||
          area.scrollHeight > area.clientHeight,
      ),
    );
    observer.observe(area);
    for (const child of area.children) observer.observe(child);
    return () => observer.disconnect();
  }, [children]);
  return (
    <div
      ref={ref}
      className={className}
      {...(scrolls && { role: "region", "aria-label": label, tabIndex: 0 })}
    >
      {children}
    </div>
  );
}
