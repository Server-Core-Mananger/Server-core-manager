import React, { useEffect, useRef, useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Badge } from '@astryxdesign/core/Badge';
import { Button } from '@astryxdesign/core/Button';
import { Card } from '@astryxdesign/core/Card';
import { Spinner } from '@astryxdesign/core/Spinner';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Table } from '@astryxdesign/core/Table';

import usePolling from './usePolling.js';
import { getTool } from './api.js';

const HISTORY_MAX = 60;

function Sparkline({ values, color = '#2563eb', max = 100, height = 72, unit = '%' }) {
  const w = 360;
  const h = height;
  const pad = 6;
  const peak = max || Math.max(1, ...values);
  const list = values.length ? values : [0];
  const points = list.map((value, index) => {
    const x = (index / Math.max(1, list.length - 1)) * w;
    const ratio = Math.min(1, Math.max(0, Number(value || 0) / peak));
    const y = h - pad - ratio * (h - pad * 2);
    return `${x.toFixed(1)},${y.toFixed(1)}`;
  });
  const area = `0,${h} ${points.join(' ')} ${w},${h}`;
  const current = list[list.length - 1] || 0;
  return (
    <VStack gap={1}>
      <HStack gap={2} vAlign="center" hAlign="between">
        <Text type="supporting" color="secondary">
          最近 {list.length} 秒
        </Text>
        <Text weight="semibold">{`${current}${unit}`}</Text>
      </HStack>
      <svg viewBox={`0 0 ${w} ${h}`} width="100%" height={h} preserveAspectRatio="none" role="img">
        <polygon points={area} fill={color} opacity="0.12" />
        <polyline points={points.join(' ')} fill="none" stroke={color} strokeWidth="2" vectorEffect="non-scaling-stroke" />
      </svg>
    </VStack>
  );
}

function MetricCard({ label, value, note }) {
  return (
    <Card padding={4} elevation="low" minHeight={92}>
      <VStack gap={1}>
        <Text type="supporting" color="secondary">
          {label}
        </Text>
        <Text type="large" weight="semibold">
          {value}
        </Text>
        {note ? (
          <Text type="supporting" color="secondary">
            {note}
          </Text>
        ) : null}
      </VStack>
    </Card>
  );
}

export default function PerformancePage() {
  const [live, setLive] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [history, setHistory] = useState({
    cpu: [],
    mem: [],
    diskBusy: [],
    rx: [],
    tx: [],
    rxMax: 1024,
    txMax: 1024,
  });
  const busyRef = useRef(false);

  const load = async (silent = false) => {
    if (busyRef.current) return;
    busyRef.current = true;
    if (!silent) setLoading(true);
    try {
      const payload = await getTool('live');
      const info = payload.data || null;
      setLive(info);
      setError('');
      if (info) {
        const diskBusy = (info.Disks || []).reduce((max, disk) => Math.max(max, Number(disk.BusyPercent || 0)), 0);
        const rx = (info.Network || []).reduce((sum, nic) => sum + Number(nic.ReceiveKBps || 0), 0);
        const tx = (info.Network || []).reduce((sum, nic) => sum + Number(nic.SendKBps || 0), 0);
        setHistory((prev) => {
          const push = (arr, value) => [...arr, value].slice(-HISTORY_MAX);
          return {
            cpu: push(prev.cpu, Number(info.Cpu?.Total || 0)),
            mem: push(prev.mem, Number(info.Memory?.UsedPercent || 0)),
            diskBusy: push(prev.diskBusy, diskBusy),
            rx: push(prev.rx, rx),
            tx: push(prev.tx, tx),
            rxMax: Math.max(prev.rxMax * 0.98, rx * 1.2, 256),
            txMax: Math.max(prev.txMax * 0.98, tx * 1.2, 256),
          };
        });
      }
    } catch (e) {
      if (!silent) setError(e.message || String(e));
    } finally {
      busyRef.current = false;
      setLoading(false);
    }
  };

  useEffect(() => {
    load();
  }, []);

  usePolling(() => load(true), 1000);

  if (loading && !live) {
    return (
      <Card padding={8} elevation="low">
        <VStack gap={3} hAlign="center">
          <Spinner size="lg" label="正在采样实时性能数据…" />
        </VStack>
      </Card>
    );
  }

  if (error && !live) {
    return (
      <Card variant="red" padding={4}>
        <VStack gap={3}>
          <Text weight="semibold">读取实时性能失败</Text>
          <Text type="supporting">{error}</Text>
          <Button label="重试" variant="primary" onClick={() => load(false)} />
        </VStack>
      </Card>
    );
  }

  const cpu = live?.Cpu || {};
  const mem = live?.Memory || {};
  const cores = cpu.Cores || [];
  const disks = live?.Disks || [];
  const nics = live?.Network || [];
  const procs = live?.Processes || [];
  const netTotalRx = nics.reduce((sum, nic) => sum + Number(nic.ReceiveKBps || 0), 0);
  const netTotalTx = nics.reduce((sum, nic) => sum + Number(nic.SendKBps || 0), 0);

  const diskColumns = [
    { key: 'Name', header: '盘符' },
    { key: 'Label', header: '卷标' },
    { key: 'UsedPercent', header: '已用 %' },
    { key: 'FreeGB', header: '可用 GB' },
    { key: 'ReadMBps', header: '读 MB/s' },
    { key: 'WriteMBps', header: '写 MB/s' },
    { key: 'BusyPercent', header: '活动 %' },
    { key: 'Iops', header: 'IOPS' },
  ];
  const nicColumns = [
    { key: 'Name', header: '网卡' },
    { key: 'ReceiveKBps', header: '接收 KB/s' },
    { key: 'SendKBps', header: '发送 KB/s' },
    { key: 'UtilizationPercent', header: '占用 %' },
    { key: 'BandwidthMbps', header: '带宽 Mbps' },
    { key: 'PacketsPerSec', header: '包/秒' },
  ];
  const procColumns = [
    { key: 'Name', header: '进程' },
    { key: 'Id', header: 'PID' },
    { key: 'CpuPercent', header: 'CPU %' },
    { key: 'MemMB', header: '内存 MB' },
    { key: 'Threads', header: '线程' },
    { key: 'Handles', header: '句柄' },
  ];

  return (
    <VStack gap={4}>
      <div>
        <HStack gap={3} vAlign="center" wrap="wrap">
          <Heading level={1}>性能</Heading>
          <Badge label="每秒刷新" variant="info" />
          {live?.Warming ? <Badge label="正在建立采样基线" variant="warning" /> : null}
          <Badge label={`采样 ${live?.SampleMs ?? 0} ms`} variant="neutral" />
        </HStack>
        <Text type="supporting" color="secondary" as="p">
          实时采样时间 {live?.Stamp || '—'} · CPU / 内存 / 磁盘 / 网络 / 进程，1 秒刷新一次。
        </Text>
      </div>

      {error ? (
        <Card variant="red" padding={3}>
          <Text type="supporting">{error}</Text>
        </Card>
      ) : null}

      <HStack gap={3} wrap="wrap">
        <MetricCard
          label="CPU"
          value={`${cpu.Total ?? 0}%`}
          note={`内核 ${cpu.Kernel ?? 0}% · 用户 ${cpu.User ?? 0}% · ${cpu.CoreCount ?? 0} 核`}
        />
        <MetricCard
          label="内存"
          value={`${mem.UsedPercent ?? 0}%`}
          note={`${mem.UsedGB ?? 0} / ${mem.TotalGB ?? 0} GB · 已提交 ${mem.CommittedGB ?? 0} GB`}
        />
        <MetricCard
          label="磁盘活动"
          value={`${Math.max(0, ...disks.map((d) => Number(d.BusyPercent || 0)))}%`}
          note={`${disks.length} 个分区`}
        />
        <MetricCard
          label="网络"
          value={`↓ ${Math.round(netTotalRx)} KB/s`}
          note={`↑ ${Math.round(netTotalTx)} KB/s`}
        />
        <MetricCard
          label="系统"
          value={mem.Uptime || '—'}
          note={`进程 ${mem.ProcessCount ?? 0} · 线程 ${mem.ThreadCount ?? 0} · 句柄 ${mem.HandleCount ?? 0}`}
        />
      </HStack>

      <HStack gap={3} wrap="wrap" align="stretch">
        <Card padding={4} elevation="low" width={340}>
          <VStack gap={2}>
            <Text type="label" weight="semibold">
              CPU 历史
            </Text>
            <Sparkline values={history.cpu} color="#2563eb" max={100} unit="%" />
          </VStack>
        </Card>
        <Card padding={4} elevation="low" width={340}>
          <VStack gap={2}>
            <Text type="label" weight="semibold">
              内存历史
            </Text>
            <Sparkline values={history.mem} color="#16a34a" max={100} unit="%" />
          </VStack>
        </Card>
        <Card padding={4} elevation="low" width={340}>
          <VStack gap={2}>
            <Text type="label" weight="semibold">
              磁盘活动历史
            </Text>
            <Sparkline values={history.diskBusy} color="#d97706" max={100} unit="%" />
          </VStack>
        </Card>
        <Card padding={4} elevation="low" width={340}>
          <VStack gap={2}>
            <Text type="label" weight="semibold">
              网络接收
            </Text>
            <Sparkline values={history.rx} color="#7c3aed" max={history.rxMax} unit=" KB/s" />
          </VStack>
        </Card>
      </HStack>

      {cores.length ? (
        <Card padding={4} elevation="low">
          <VStack gap={2}>
            <Text type="label" weight="semibold">
              每核占用
            </Text>
            <HStack gap={2} wrap="wrap">
              {cores.map((core) => (
                <div className="core-pill" key={core.Name}>
                  <span className="core-name">CPU {core.Name}</span>
                  <span className="core-val">{core.Percent}%</span>
                </div>
              ))}
            </HStack>
          </VStack>
        </Card>
      ) : null}

      <Card padding={4} elevation="low">
        <VStack gap={2}>
          <Text type="label" weight="semibold">
            磁盘
          </Text>
          <Table data={disks} columns={diskColumns} idKey="Name" density="compact" hasHover />
        </VStack>
      </Card>

      <Card padding={4} elevation="low">
        <VStack gap={2}>
          <Text type="label" weight="semibold">
            网络
          </Text>
          <Table data={nics} columns={nicColumns} idKey="Name" density="compact" hasHover />
        </VStack>
      </Card>

      <Card padding={4} elevation="low">
        <VStack gap={2}>
          <Text type="label" weight="semibold">
            进程（按 CPU / 内存排序）
          </Text>
          <Table data={procs} columns={procColumns} idKey="Id" density="compact" hasHover />
        </VStack>
      </Card>
    </VStack>
  );
}
