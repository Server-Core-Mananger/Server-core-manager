import { useEffect, useRef } from 'react';

// 定时轮询：页面隐藏时暂停，同一时间只允许一个请求在飞，避免慢机器上请求堆积。
export default function usePolling(fn, intervalMs) {
  const saved = useRef(fn);
  saved.current = fn;

  useEffect(() => {
    if (!intervalMs) return undefined;
    let busy = false;
    const tick = async () => {
      if (document.hidden || busy) return;
      busy = true;
      try {
        await saved.current();
      } finally {
        busy = false;
      }
    };
    const timer = setInterval(tick, intervalMs);
    const onVisible = () => {
      if (!document.hidden) tick();
    };
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      clearInterval(timer);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [intervalMs]);
}
