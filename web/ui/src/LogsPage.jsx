import React, { useEffect, useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Button } from '@astryxdesign/core/Button';
import { TextInput } from '@astryxdesign/core/TextInput';
import { Selector } from '@astryxdesign/core/Selector';
import { Badge } from '@astryxdesign/core/Badge';
import { Card } from '@astryxdesign/core/Card';
import { Spinner } from '@astryxdesign/core/Spinner';
import { Toolbar } from '@astryxdesign/core/Toolbar';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Table } from '@astryxdesign/core/Table';

import { getTool } from './api.js';
import usePolling from './usePolling.js';

const levels = [
  { value: 'All', label: '全部级别' },
  { value: 'Error', label: '错误' },
  { value: 'Warning', label: '警告' },
  { value: 'Information', label: '信息' },
];

function levelVariant(level) {
  const value = String(level || '').toLowerCase();
  if (value.includes('error') || value.includes('错误')) return 'error';
  if (value.includes('warn') || value.includes('警告')) return 'warning';
  return 'info';
}

export default function LogsPage() {
  const [sources, setSources] = useState(['System', 'Application', 'Setup']);
  const [source, setSource] = useState('System');
  const [level, setLevel] = useState('All');
  const [keyword, setKeyword] = useState('');
  const [max, setMax] = useState('100');
  const [rows, setRows] = useState([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');

  const load = async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const payload = await getTool('logs', { source, level, keyword, max });
      setRows(Array.isArray(payload.rows) ? payload.rows : []);
      setError('');
      if (Array.isArray(payload.sources) && payload.sources.length) setSources(payload.sources);
    } catch (e) {
      setError(e.message || String(e));
    } finally {
      if (!silent) setLoading(false);
    }
  };

  useEffect(() => {
    load();
  }, []);

  usePolling(() => load(true), 10000);

  const columns = [
    { key: 'Time', header: '时间' },
    {
      key: 'Level',
      header: '级别',
      renderCell: (row) => <Badge label={row.Level} variant={levelVariant(row.Level)} />,
    },
    { key: 'Source', header: '来源' },
    { key: 'Id', header: '事件 ID' },
    { key: 'Message', header: '消息' },
  ];

  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>事件</Heading>
        <Text type="supporting" color="secondary" as="p">
          查询本机事件日志。默认读取最近 24 小时的 System 日志，最多显示 500 条。
        </Text>
      </div>
      <Toolbar
        label="日志查询"
        startContent={
          <HStack gap={2} wrap="wrap" vAlign="end">
            <Selector
              label="日志源"
              options={sources.map((name) => ({ value: name, label: name }))}
              value={source}
              onChange={(value) => setSource(value || 'System')}
              width={160}
            />
            <Selector
              label="级别"
              options={levels}
              value={level}
              onChange={(value) => setLevel(value || 'All')}
              width={130}
            />
            <TextInput
              label="关键字"
              placeholder="可选"
              value={keyword}
              onChange={setKeyword}
              width={220}
            />
            <TextInput
              label="条数"
              value={max}
              onChange={setMax}
              width={90}
            />
          </HStack>
        }
        endContent={<Button label="查询" variant="primary" onClick={load} isLoading={loading} />}
      />
      {error ? (
        <Card variant="red" padding={3}>
          <Text type="supporting">{error}</Text>
        </Card>
      ) : null}
      {loading && rows.length === 0 ? (
        <Card padding={6} elevation="low">
          <VStack gap={3} hAlign="center">
            <Spinner size="lg" label="正在读取事件日志…" />
          </VStack>
        </Card>
      ) : (
        <Table
          data={rows}
          columns={columns}
          idKey={(row) => `${row.Time}|${row.Id}|${row.Source}`}
          density="compact"
          hasHover
          textOverflow="truncate"
          emptyState="没有匹配的事件"
        />
      )}
    </VStack>
  );
}
