import React, { useRef, useState } from 'react';

const clamp = (value, min, max) => Math.min(max, Math.max(min, value));

export default function LampToggle({ mode, onToggle }) {
  const on = mode === 'dark';
  const [pull, setPull] = useState(0);
  const drag = useRef(null);

  const down = (event) => {
    event.currentTarget.setPointerCapture?.(event.pointerId);
    drag.current = { startY: event.clientY, moved: 0 };
  };

  const move = (event) => {
    if (!drag.current) return;
    const distance = clamp(event.clientY - drag.current.startY, 0, 40);
    drag.current.moved = distance;
    setPull(distance);
  };

  const up = () => {
    if (!drag.current) return;
    const distance = drag.current.moved;
    drag.current = null;
    setPull(0);
    if (distance > 18 || distance < 3) onToggle();
  };

  const key = (event) => {
    if (event.key === ' ' || event.key === 'Enter') {
      event.preventDefault();
      onToggle();
    }
  };

  return (
    <div
      className="lamp"
      data-on={on ? 'true' : undefined}
      style={{ '--pull': `${pull}px`, '--cord': (52 + pull) / 100 }}
    >
      <span className="lamp-light" aria-hidden="true" />
      <span className="lamp-shade" aria-hidden="true" />
      <span className="lamp-bulb" aria-hidden="true" />
      <span className="lamp-cord" aria-hidden="true" />
      <button
        className="lamp-bead"
        type="button"
        role="switch"
        aria-checked={on}
        aria-label={on ? '切换浅色模式' : '切换深色模式'}
        onPointerDown={down}
        onPointerMove={move}
        onPointerUp={up}
        onPointerCancel={up}
        onKeyDown={key}
      />
      <span className="lamp-label">{on ? '深色' : '浅色'}</span>
    </div>
  );
}
