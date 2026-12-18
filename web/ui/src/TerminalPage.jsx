import React, { useEffect, useRef, useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Badge } from '@astryxdesign/core/Badge';
import { HStack, VStack } from '@astryxdesign/core/Stack';

import { getJson, postForm } from './api.js';

const HISTORY_KEY = 'scm-ps-history';
const ANSI_RE = /\u001b\[[0-9;]*m/g;

const FG = {
  30: '#0c0c0c',
  31: '#f14c4c',
  32: '#23d18b',
  33: '#f5f543',
  34: '#3b8eea',
  35: '#d670d6',
  36: '#29b8db',
  37: '#d4d4d4',
  90: '#767676',
  91: '#f14c4c',
  92: '#23d18b',
  93: '#f5f543',
  94: '#3b8eea',
  95: '#d670d6',
  96: '#29b8db',
  97: '#ffffff',
};
const BG = {
  41: '#5a1d1d',
  42: '#1e4620',
  43: '#5a4a12',
  44: '#1d3b5c',
  45: '#4a1d4a',
  46: '#1d4a4a',
  47: '#6e6e6e',
};

function stripAnsi(text) {
  return String(text || '').replace(ANSI_RE, '');
}

function renderAnsi(line) {
  const parts = String(line || '').split(/(\u001b\[[0-9;]*m)/g);
  let fg = null;
  let bg = null;
  let bold = false;
  let dim = false;
  const spans = [];
  parts.forEach((part, index) => {
    if (!part) return;
    if (part.startsWith('\u001b[') && part.endsWith('m')) {
      const codes = part.slice(2, -1).split(';').map((n) => Number(n || 0));
      codes.forEach((code) => {
        if (code === 0) { fg = null; bg = null; bold = false; dim = false; }
        else if (code === 1) bold = true;
        else if (code === 2) dim = true;
        else if (code === 22) { bold = false; dim = false; }
        else if (code === 39) fg = null;
        else if (code === 49) bg = null;
        else if (FG[code]) fg = FG[code];
        else if (BG[code]) bg = BG[code];
      });
      return;
    }
    const clean = part.replace(/\r/g, '');
    if (!clean) return;
    spans.push(
      <span
        key={index}
        style={{
          color: fg || undefined,
          backgroundColor: bg || undefined,
          fontWeight: bold ? 700 : undefined,
          opacity: dim ? 0.7 : undefined,
        }}
      >
        {clean}
      </span>
    );
  });
  if (!spans.length) return '\u00a0';
  return spans;
}

function loadHistory() {
  try {
    const raw = localStorage.getItem(HISTORY_KEY);
    const arr = raw ? JSON.parse(raw) : [];
    return Array.isArray(arr) ? arr : [];
  } catch {
    return [];
  }
}

export default function TerminalPage() {
  const [lines, setLines] = useState([]);
  const [connected, setConnected] = useState(false);
  const [running, setRunning] = useState(false);
  const [cwd, setCwd] = useState('');
  const [prompt, setPrompt] = useState('PS> ');
  const [input, setInput] = useState('');
  const [history, setHistory] = useState(loadHistory);
  const [histIndex, setHistIndex] = useState(-1);
  const [autoScroll, setAutoScroll] = useState(true);
  const [fontSize, setFontSize] = useState(13.5);
  const [busy, setBusy] = useState('');

  const linesRef = useRef([]);
  const seqRef = useRef(0);
  const runningRef = useRef(false);
  const aliveRef = useRef(true);
  const timerRef = useRef(null);
  const scrollRef = useRef(null);
  const inputRef = useRef(null);
  const inFlightRef = useRef(false);
  const pollAgainRef = useRef(false);
  const genRef = useRef(0);
  const submittingRef = useRef(false);

  const setRun = (value) => {
    runningRef.current = value;
    setRunning(value);
  };

  const appendLocal = (text, kind = 'sys') => {
    const next = [...linesRef.current, text].slice(-5000);
    linesRef.current = next;
    setLines(next);
  };

  const poll = async () => {
    if (!aliveRef.current) return;
    // 单飞：同一时间只允许一个 poll 在途，避免并发响应把同一批输出追加两次
    if (inFlightRef.current) {
      pollAgainRef.current = true;
      return;
    }
    if (timerRef.current) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    inFlightRef.current = true;
    const gen = genRef.current;
    let delay = 900;
    let ok = false;
    try {
      const p = await getJson('/api/console/poll', { since: seqRef.current });
      if (gen === genRef.current) {
        if (p.reset) {
          linesRef.current = [];
          seqRef.current = 0;
        }
        if (Array.isArray(p.lines) && p.lines.length) {
          const incoming = p.lines.map((entry) => String(entry.text ?? '').replace(/\r/g, ''));
          const next = [...linesRef.current, ...incoming].slice(-5000);
          linesRef.current = next;
          setLines(next);
        }
        if (p.seq != null) seqRef.current = Number(p.seq);
        setRun(!!p.running);
        setCwd(p.cwd || '');
        setPrompt(p.prompt || `PS ${p.cwd || ''}> `);
        setConnected(true);
        delay = p.running ? 150 : 900;
        ok = true;
      }
    } catch {
      if (gen === genRef.current) {
        setConnected(false);
        delay = 1500;
        ok = true;
      }
    } finally {
      inFlightRef.current = false;
    }
    if (!aliveRef.current) return;
    if (timerRef.current) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    if (!ok || gen !== genRef.current) {
      timerRef.current = setTimeout(poll, 60);
      return;
    }
    const nextDelay = pollAgainRef.current ? 30 : delay;
    pollAgainRef.current = false;
    timerRef.current = setTimeout(poll, nextDelay);
  };

  useEffect(() => {
    aliveRef.current = true;
    poll();
    return () => {
      aliveRef.current = false;
      if (timerRef.current) clearTimeout(timerRef.current);
    };
  }, []);

  useEffect(() => {
    if (autoScroll && scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }, [lines, autoScroll]);

  const remember = (command) => {
    const next = [command, ...history.filter((item) => item !== command)].slice(0, 200);
    setHistory(next);
    try { localStorage.setItem(HISTORY_KEY, JSON.stringify(next)); } catch { /* 忽略存储失败 */ }
  };

  const run = async (command) => {
    const text = String(command || '').trim();
    if (!text) return;
    if (runningRef.current) {
      appendLocal('\u001b[33m当前有命令正在运行，请先停止或等待完成\u001b[0m');
      return;
    }
    if (submittingRef.current) return;
    submittingRef.current = true;
    remember(text);
    setInput('');
    setHistIndex(-1);
    try {
      await postForm('/api/console/run', { command: text });
      setRun(true);
      pollAgainRef.current = true;
      poll();
    } catch (e) {
      appendLocal(`\u001b[31m${e.message || e}\u001b[0m`);
    } finally {
      submittingRef.current = false;
    }
  };

  const stop = async () => {
    setBusy('stop');
    try {
      await postForm('/api/console/stop', {});
    } catch (e) {
      appendLocal(`\u001b[31m${e.message || e}\u001b[0m`);
    } finally {
      setBusy('');
    }
  };

  const reset = async () => {
    if (!window.confirm('确定重置 PowerShell 会话？变量、当前目录与已加载模块都会清空。')) return;
    setBusy('reset');
    try {
      genRef.current += 1;
      const r = await postForm('/api/console/reset', {});
      linesRef.current = [];
      setLines([]);
      if (r.seq != null) seqRef.current = Number(r.seq);
      setCwd(r.cwd || '');
      setPrompt(`PS ${r.cwd || ''}> `);
      setRun(false);
      appendLocal('\u001b[90m会话已重置\u001b[0m');
      pollAgainRef.current = true;
      poll();
    } catch (e) {
      appendLocal(`\u001b[31m${e.message || e}\u001b[0m`);
    } finally {
      setBusy('');
    }
  };

  const clearScreen = () => {
    linesRef.current = [];
    setLines([]);
    inputRef.current?.focus();
  };

  const copyAll = async () => {
    const text = linesRef.current.map(stripAnsi).join('\n');
    try {
      await navigator.clipboard.writeText(text);
      appendLocal('\u001b[90m已复制全部输出\u001b[0m');
    } catch {
      const ta = document.createElement('textarea');
      ta.value = text;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      document.body.removeChild(ta);
      appendLocal('\u001b[90m已复制全部输出\u001b[0m');
    }
  };

  const onKeyDown = (event) => {
    if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault();
      const caret = event.target.selectionStart;
      const atEnd = caret === input.length;
      const hasSelection = event.target.selectionStart !== event.target.selectionEnd;
      if (running && input.trim() === '') return;
      if (event.ctrlKey && event.altKey) return;
      run(input);
      return;
    }
    if (event.key === 'ArrowUp') {
      if (!history.length) return;
      event.preventDefault();
      const nextIndex = Math.min(history.length - 1, histIndex + 1);
      setHistIndex(nextIndex);
      setInput(history[nextIndex] || '');
      return;
    }
    if (event.key === 'ArrowDown') {
      if (histIndex < 0) return;
      event.preventDefault();
      const nextIndex = histIndex - 1;
      setHistIndex(nextIndex);
      setInput(nextIndex >= 0 ? history[nextIndex] || '' : '');
      return;
    }
    if (event.ctrlKey && (event.key === 'c' || event.key === 'C')) {
      const sel = window.getSelection();
      if (!sel || String(sel).length === 0) {
        event.preventDefault();
        if (runningRef.current) stop();
      }
    }
  };

  return (
    <VStack gap={3}>
      <div>
        <HStack gap={3} vAlign="center" wrap="wrap">
          <Heading level={1}>PowerShell</Heading>
          <Badge label="持久会话" variant="info" />
          <Badge label={connected ? '已连接' : '连接中…'} variant={connected ? 'success' : 'warning'} />
          {running ? <Badge label="运行中" variant="warning" /> : null}
        </HStack>
        <Text type="supporting" color="secondary" as="p">
          类 MCS 控制台：保持变量/目录/模块，实时流式输出，支持 ANSI 彩色、上下键历史、清屏与停止。命令以面板服务账户身份运行。
        </Text>
      </div>

      <div className="ps-wrap">
        <div className="ps-head">
          <div className="ps-title">
            <span className={`ps-dot ${connected ? 'on' : ''}`} />
            SCM PowerShell · {running ? '运行中' : '空闲'} · {cwd || '…'}
          </div>
          <div className="ps-tools">
            <button type="button" className="ps-tool ps-danger" onClick={stop} disabled={!running || busy === 'stop'}>
              ■ 停止
            </button>
            <button type="button" className="ps-tool" onClick={clearScreen}>清屏</button>
            <button type="button" className="ps-tool" onClick={copyAll}>复制全部</button>
            <button
              type="button"
              className={`ps-tool ${autoScroll ? 'active' : ''}`}
              onClick={() => setAutoScroll((v) => !v)}
            >
              自动滚动：{autoScroll ? '开' : '关'}
            </button>
            <button type="button" className="ps-tool" onClick={() => setFontSize((v) => Math.max(11, v - 1))}>A-</button>
            <button type="button" className="ps-tool" onClick={() => setFontSize((v) => Math.min(20, v + 1))}>A+</button>
            <button type="button" className="ps-tool" onClick={reset} disabled={busy === 'reset'}>重置会话</button>
          </div>
        </div>

        <div className="ps-screen" ref={scrollRef} style={{ fontSize: `${fontSize}px` }} onClick={() => inputRef.current?.focus()}>
          {lines.length === 0 ? (
            <div className="ps-line ps-dim">
              {connected ? '控制台已清空，输入命令开始（上下键可翻历史命令）' : '正在连接控制台…'}
            </div>
          ) : (
            lines.map((line, index) => (
              <div className="ps-line" key={index}>
                {renderAnsi(line)}
              </div>
            ))
          )}
        </div>

        <form
          className="ps-inputrow"
          onSubmit={(event) => {
            event.preventDefault();
            run(input);
          }}
        >
          <span className="ps-prompt">{prompt}</span>
          <input
            ref={inputRef}
            className="ps-input"
            value={input}
            onChange={(event) => setInput(event.target.value)}
            onKeyDown={onKeyDown}
            spellCheck={false}
            autoComplete="off"
            autoCapitalize="off"
            placeholder={running ? '命令运行中…（Ctrl+C 停止）' : '输入 PowerShell 命令，回车执行'}
          />
          <button className="ps-send" type="submit" disabled={running && input.trim() === ''}>
            {running ? '运行中' : '执行'}
          </button>
        </form>
      </div>
    </VStack>
  );
}
