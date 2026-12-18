import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Button } from '@astryxdesign/core/Button';
import { TextInput } from '@astryxdesign/core/TextInput';
import { Card } from '@astryxdesign/core/Card';
import { Spinner } from '@astryxdesign/core/Spinner';
import { Toolbar } from '@astryxdesign/core/Toolbar';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { useToast } from '@astryxdesign/core/Toast';
import {
  Table,
  TableSelectionToolbar,
  useTableSelection,
  useTableSelectionState,
} from '@astryxdesign/core/Table';

import { getTool, toolAction } from './api.js';
import usePolling from './usePolling.js';

export default function TablePage({
  slug,
  title,
  description,
  columns,
  rowKey,
  searchPlaceholder = '筛选',
  actions = [],
  refreshMs = 5000,
}) {
  const toast = useToast();
  const [rows, setRows] = useState([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [query, setQuery] = useState('');
  const [busy, setBusy] = useState('');
  const [selectedKeys, setSelectedKeys] = useState(() => new Set());

  const keyOf = useCallback(
    (row) => (typeof rowKey === 'function' ? rowKey(row) : String(row[rowKey])),
    [rowKey]
  );

  const load = async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const payload = await getTool(slug);
      setRows(Array.isArray(payload.rows) ? payload.rows : []);
      setError('');
    } catch (e) {
      setError(e.message || String(e));
    } finally {
      if (!silent) setLoading(false);
    }
  };

  useEffect(() => {
    load();
  }, [slug]);

  usePolling(() => load(true), refreshMs);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return rows;
    return rows.filter((row) =>
      Object.values(row).some((value) => String(value ?? '').toLowerCase().includes(q))
    );
  }, [rows, query]);

  const { selectionConfig, selectionState } = useTableSelectionState({
    data: filtered,
    idKey: keyOf,
    selectedKeys,
    setSelectedKeys,
    getRowLabel: (row) => String(row.Name ?? row.DisplayName ?? keyOf(row)),
  });
  const selectionPlugin = useTableSelection(selectionConfig);

  const run = async (action) => {
    const targets = filtered.filter((row) => selectionState.selectedKeys.has(keyOf(row)));
    if (!targets.length) return;
    if (action.confirm && !window.confirm(action.confirm)) return;
    setBusy(action.op);
    const failed = [];
    for (const row of targets) {
      try {
        await toolAction(action.op, action.getArgs ? action.getArgs(row) : {});
      } catch (e) {
        failed.push(`${action.label}失败：${e.message || e}`);
      }
    }
    await load();
    setBusy('');
    if (failed.length) {
      toast({ body: failed[0], type: 'error', isAutoHide: false });
    } else {
      toast({ body: `${action.label}完成（${targets.length} 项）` });
      selectionState.clearSelection();
    }
  };

  let body;
  if (loading && rows.length === 0) {
    body = (
      <Card padding={8} elevation="low">
        <VStack gap={3} hAlign="center">
          <Spinner size="lg" label="正在读取…" />
        </VStack>
      </Card>
    );
  } else if (error && rows.length === 0) {
    body = (
      <Card variant="red" padding={4} elevation="low">
        <VStack gap={3}>
          <Text weight="semibold">读取失败</Text>
          <Text type="supporting">{error}</Text>
          <HStack gap={2}>
            <Button label="重试" variant="primary" onClick={load} />
          </HStack>
        </VStack>
      </Card>
    );
  } else {
    body = (
      <VStack gap={3}>
        {actions.length && selectionState.hasSelection ? (
          <TableSelectionToolbar
            selection={selectionState}
            renderSelectionLabel={(count) => `已选 ${count} 项`}
            clearLabel="清除选择"
            startContent={
              <HStack gap={2} wrap="wrap">
                {actions.map((action) => (
                  <Button
                    key={action.op}
                    label={action.label}
                    variant={action.variant || 'secondary'}
                    isDisabled={!!busy}
                    isLoading={busy === action.op}
                    onClick={() => run(action)}
                  />
                ))}
              </HStack>
            }
          />
        ) : null}
        <Table
          data={filtered}
          columns={columns}
          idKey={keyOf}
          plugins={{ selection: selectionPlugin }}
          density="compact"
          hasHover
          textOverflow="truncate"
          emptyState={query ? '没有匹配的行' : '没有数据'}
        />
        {error ? (
          <Card variant="red" padding={3}>
            <Text type="supporting">{error}</Text>
          </Card>
        ) : null}
      </VStack>
    );
  }

  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>{title}</Heading>
        {description ? (
          <Text type="supporting" color="secondary" as="p">
            {description}
          </Text>
        ) : null}
      </div>
      <Toolbar
        label="筛选与刷新"
        startContent={
          <TextInput
            label="筛选"
            isLabelHidden
            placeholder={searchPlaceholder}
            value={query}
            onChange={setQuery}
            hasClear
            startIcon="search"
            width={320}
          />
        }
        endContent={
          <HStack gap={2} vAlign="center">
            <Text type="supporting" color="secondary">
              共 {filtered.length} / {rows.length} 项
            </Text>
            <Button label="刷新" onClick={load} isLoading={loading} />
          </HStack>
        }
      />
      {body}
    </VStack>
  );
}
