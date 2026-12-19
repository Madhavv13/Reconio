import { useRef, type KeyboardEvent, type PointerEvent } from "react";
import { MAX_WIDTH, MIN_WIDTH } from "./useColumnLayout";

/** Pixels one arrow key press moves the edge; Shift moves it further. */
const STEP = 10;
const BIG_STEP = 50;

type Props = {
  /** The column's name: "Resize Host column". */
  name: string;
  width: number;
  onResize: (px: number) => void;
  /** Back to the column's own width. */
  onReset: () => void;
};

// RES-02: the right edge of a column header. It is a window splitter (ARIA separator that takes
// focus), so a keyboard or a screen reader can resize without a pointer: Left and Right change
// the width, Home and End jump to the narrowest and widest. Dragging uses pointer capture, so
// the drag keeps working when the pointer leaves the handle. Double click resets the width.
export function ColumnResizer({ name, width, onResize, onReset }: Props) {
  const drag = useRef<{ x: number; width: number } | null>(null);

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    const step = e.shiftKey ? BIG_STEP : STEP;
    const to = e.key === "ArrowLeft" ? width - step : e.key === "ArrowRight" ? width + step : e.key === "Home" ? MIN_WIDTH : e.key === "End" ? MAX_WIDTH : null;
    if (to == null) return;
    e.preventDefault();
    // The row below handles arrow keys too; this is not for it.
    e.stopPropagation();
    onResize(to);
  };

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { x: e.clientX, width };
  };

  return (
    <div
      className="col-resize"
      role="separator"
      aria-orientation="vertical"
      aria-label={`Resize ${name} column`}
      aria-valuemin={MIN_WIDTH}
      aria-valuemax={MAX_WIDTH}
      aria-valuenow={width}
      aria-valuetext={`${width} pixels`}
      tabIndex={0}
      onKeyDown={onKeyDown}
      onPointerDown={onPointerDown}
      onPointerMove={(e) => drag.current && onResize(drag.current.width + e.clientX - drag.current.x)}
      onPointerUp={() => (drag.current = null)}
      onPointerCancel={() => (drag.current = null)}
      onDoubleClick={onReset}
    />
  );
}
