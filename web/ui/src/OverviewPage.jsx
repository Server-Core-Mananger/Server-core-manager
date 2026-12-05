import React, { useEffect, useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Badge } from '@astryxdesign/core/Badge';
import { Button } from '@astryxdesign/core/Button';
import { Card } from '@astryxdesign/core/Card';
import { Spinner } from '@astryxdesign/core/Spinner';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Table } from '@astryxdesign/core/Table';

import { getTool } from './api.js';

function Metric({ label, value, note }) {
  return (
    <Card padding={4} elevation="low" minHeight={96}>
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

export default function OverviewPage() {
  const [data, setData] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');

  const load = async () => {
    setLoading(true);
    setError('');
    try {
      const payload = await getTool('overview');
      setData(payload.data || null);
    } catch (e) {
      setError(e.message || String(e));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    load();
  }, []);

  if (loading && !data) {
    return (
      <Card padding={8} elevation="low">
        <VStack gap={3} hAlign="center">
          <Spinner size="lg" label="正在读取概览…" />
        </VStack>
      </Card>
    );
  }

  if (error && !data) {
    return (
      <Card variant="red" padding={4}>
        <VStack gap={3}>
          <Text weight="semibold">读取概览失败</Text>
          <Text type="supporting">{error}</Text>
          <Button label="重试" variant="primary" onClick={load} />
        </VStack>
      </Card>
    );
  }

  const detail = data?.details || {};
  const essentials = data?.essentials || [];
  const disks = detail.Disks || [];
  const procs = detail.TopProcs || [];
  const services = detail.Services || [];

  const diskColumns = [
    { key: 'Drive', header: '盘符' },
    { key: 'Label', header: '卷标' },
    { key: 'TotalGB', header: '总容量 GB' },
    { key: 'FreeGB', header: '可用 GB' },
    { key: 'UsedPercent', header: '已用 %' },
  ];
  const procColumns = [
    { key: 'Name', header: '进程' },
    { key: 'Id', header: 'PID' },
    { key: 'CpuSec', header: 'CPU 秒' },
    { key: 'MemMB', header: '内存 MB' },
  ];
  const serviceColumns = [
    { key: 'Name', header: '服务' },
    {
      key: 'State',
      header: '状态',
      renderCell: (row) => (
        <Badge
          label={row.State}
          variant={String(row.State).toLowerCase().includes('running') || row.State === 'Running' ? 'success' : 'neutral'}
        />
      ),
    },
  ];

  return (
    <VStack gap={4}>
      <div>
        <HStack gap={3} vAlign="center" wrap="wrap">
          <Heading level={1}>概览</Heading>
          <Badge
            label={detail.Pending ? '有挂起的重启' : '运行正常'}
            variant={detail.Pending ? 'warning' : 'success'}
          />
        </HStack>
        <Text type="supporting" color="secondary" as="p">
          {detail.Computer} · {detail.OsCaption}（build {detail.OsBuild}） · 数据时间 {detail.Stamp}
        </Text>
      </div>

      <HStack gap={3} wrap="wrap">
        <Metric label="CPU" value={`${detail.CpuPercent ?? 0}%`} note="当前平均占用" />
        <Metric
          label="内存"
          value={`${detail.MemPercent ?? 0}%`}
          note={`${detail.MemUsedMB ?? 0} / ${detail.MemTotalMB ?? 0} MB`}
        />
        <Metric label="运行时长" value={detail.Uptime || '—'} note={`上次启动 ${detail.LastBoot || '—'}`} />
        <Metric label="网络" value={detail.IpAddress || '—'} note={detail.Domain || '未加域'} />
      </HStack>

      <HStack gap={3} align="stretch" wrap="wrap">
        <Card padding={4} elevation="low">
          <VStack gap={2}>
            <Text type="label" weight="semibold">
              基本信息
            </Text>
            {essentials.map((item) => (
              <HStack key={item.Item} gap={3} vAlign="start">
                <Text type="supporting" color="secondary">
                  {item.Item}
                </Text>
                <Text type="supporting">{item.Value}</Text>
              </HStack>
            ))}
            {essentials.length === 0 ? (
              <Text type="supporting" color="secondary">
                没有可显示的条目
              </Text>
            ) : null}
          </VStack>
        </Card>
        <Card padding={4} elevation="low">
          <VStack gap={2}>
            <Text type="label" weight="semibold">
              关注的服务器
            </Text>
            <Table data={services} columns={serviceColumns} idKey="Name" density="compact" />
          </VStack>
        </Card>
      </HStack>

      <Card padding={4} elevation="low">
        <VStack gap={2}>
          <Text type="label" weight="semibold">
            磁盘
          </Text>
          <Table data={disks} columns={diskColumns} idKey="Drive" density="compact" />
        </VStack>
      </Card>

      <Card padding={4} elevation="low">
        <VStack gap={2}>
          <Text type="label" weight="semibold">
            内存占用前 10 的进程
          </Text>
          <Table data={procs} columns={procColumns} idKey="Id" density="compact" />
        </VStack>
      </Card>
    </VStack>
  );
}
