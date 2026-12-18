import React, { useEffect, useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Button } from '@astryxdesign/core/Button';
import { Card } from '@astryxdesign/core/Card';
import { Spinner } from '@astryxdesign/core/Spinner';
import { Selector } from '@astryxdesign/core/Selector';
import { TextInput } from '@astryxdesign/core/TextInput';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { Toolbar } from '@astryxdesign/core/Toolbar';
import { useToast } from '@astryxdesign/core/Toast';
import {
  Table,
  TableSelectionToolbar,
  useTableSelection,
  useTableSelectionState,
} from '@astryxdesign/core/Table';

import AutoTable from './AutoTable.jsx';
import usePolling from './usePolling.js';
import { getTool, postForm, toolAction } from './api.js';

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

function Section({ title, children }) {
  return (
    <Card padding={4} elevation="low">
      <VStack gap={2}>
        <Text type="label" weight="semibold">
          {title}
        </Text>
        {children}
      </VStack>
    </Card>
  );
}

function useToolData(slug, params = {}, intervalMs = 0) {
  const [data, setData] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const key = JSON.stringify(params);

  const load = async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const payload = await getTool(slug, params);
      setData(payload);
      setError('');
    } catch (e) {
      setError(e.message || String(e));
    } finally {
      if (!silent) setLoading(false);
    }
  };

  useEffect(() => {
    load(false);
  }, [slug, key]);

  usePolling(() => load(true), intervalMs);

  return { data, loading, error, reload: () => load(false) };
}

function LoadingOrError({ loading, error, label, onRetry }) {
  if (loading) {
    return (
      <Card padding={8} elevation="low">
        <VStack gap={3} hAlign="center">
          <Spinner size="lg" label={label} />
        </VStack>
      </Card>
    );
  }
  if (error) {
    return (
      <Card variant="red" padding={4}>
        <VStack gap={3}>
          <Text weight="semibold">读取失败</Text>
          <Text type="supporting">{error}</Text>
          <Button label="重试" variant="primary" onClick={onRetry} />
        </VStack>
      </Card>
    );
  }
  return null;
}

export function PerformancePage() {
  const { data, loading, error, reload } = useToolData('performance');
  const info = data?.data || {};
  if (loading || error) return <LoadingOrError loading={loading} error={error} label="正在采样性能数据…" onRetry={reload} />;
  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>性能</Heading>
        <Text type="supporting" color="secondary" as="p">
          采样时间 {info.Stamp || '—'} · CPU、内存、磁盘与高占用进程。
        </Text>
      </div>
      <HStack gap={3} wrap="wrap">
        <Metric label="CPU" value={`${info.CpuPercent ?? 0}%`} />
        <Metric label="内存" value={`${info.MemPercent ?? 0}%`} note={`${info.MemUsedGB ?? 0} / ${info.MemTotalGB ?? 0} GB`} />
      </HStack>
      <Section title="磁盘">
        <AutoTable rows={info.Disks} emptyState="没有磁盘数据" />
      </Section>
      <Section title="高占用进程">
        <AutoTable rows={info.Processes} emptyState="没有进程数据" />
      </Section>
      <Section title="最近事件">
        <AutoTable rows={info.Events} emptyState="没有事件" />
      </Section>
      {Array.isArray(info.Notes) && info.Notes.length ? (
        <Card padding={4} variant="muted">
          <VStack gap={1}>
            {info.Notes.map((note, index) => (
              <Text key={index} type="supporting">
                {String(note)}
              </Text>
            ))}
          </VStack>
        </Card>
      ) : null}
    </VStack>
  );
}

function TwoSectionPage({ slug, title, description, firstKey, firstTitle, secondKey, secondTitle }) {
  const { data, loading, error, reload } = useToolData(slug);
  const info = data?.data || {};
  if (loading || error) return <LoadingOrError loading={loading} error={error} label="正在读取…" onRetry={reload} />;
  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>{title}</Heading>
        <Text type="supporting" color="secondary" as="p">
          {description}
        </Text>
      </div>
      <Section title={firstTitle}>
        <AutoTable rows={info[firstKey]} emptyState="没有数据" />
      </Section>
      <Section title={secondTitle}>
        <AutoTable rows={info[secondKey]} emptyState="没有数据" />
      </Section>
    </VStack>
  );
}

export function NetworkPage() {
  const toast = useToast();
  const { data, loading, error, reload } = useToolData('network', {}, 3000);
  const info = data?.data || {};
  const adapters = info.Adapters || [];
  const [adapter, setAdapter] = useState('');
  const [dhcp, setDhcp] = useState('1');
  const [ip, setIp] = useState('');
  const [prefix, setPrefix] = useState('24');
  const [gateway, setGateway] = useState('');
  const [dns, setDns] = useState('');
  const [busy, setBusy] = useState(false);

  const apply = async () => {
    if (!adapter) {
      toast({ body: '先选择网卡', type: 'error' });
      return;
    }
    setBusy(true);
    try {
      const result = await postForm('/api/netconfig', {
        adapter,
        dhcp,
        ip,
        prefix,
        gateway,
        dns,
      });
      toast({ body: result.message || '已应用' });
      await reload();
    } catch (e) {
      toast({ body: e.message || String(e), type: 'error', isAutoHide: false });
    } finally {
      setBusy(false);
    }
  };

  if (loading || error) {
    return <LoadingOrError loading={loading} error={error} label="正在读取网络信息…" onRetry={reload} />;
  }

  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>网络</Heading>
        <Text type="supporting" color="secondary" as="p">
          网卡、IP、网关、DNS 与路由表。修改 IP 需要管理员权限，可能会短暂断网。
        </Text>
      </div>

      <Card padding={4} elevation="low">
        <VStack gap={3}>
          <Text type="label" weight="semibold">
            IP 配置
          </Text>
          <HStack gap={2} wrap="wrap" vAlign="end">
            <Selector
              label="网卡"
              options={adapters.map((item) => ({ value: item.Name, label: item.Name }))}
              value={adapter || null}
              onChange={(value) => setAdapter(value || '')}
              width={220}
            />
            <Selector
              label="方式"
              options={[
                { value: '1', label: 'DHCP 自动' },
                { value: '0', label: '静态 IP' },
              ]}
              value={dhcp}
              onChange={(value) => setDhcp(value || '1')}
              width={150}
            />
            <TextInput label="IP" value={ip} onChange={setIp} width={160} />
            <TextInput label="前缀" value={prefix} onChange={setPrefix} width={90} />
            <TextInput label="网关" value={gateway} onChange={setGateway} width={160} />
            <TextInput label="DNS" value={dns} onChange={setDns} placeholder="逗号分隔" width={220} />
            <Button label="应用" variant="primary" onClick={apply} isLoading={busy} />
          </HStack>
          <Text type="supporting" color="secondary">
            选 DHCP 时只需选择网卡；静态 IP 需要填写 IP，前缀默认 24。
          </Text>
        </VStack>
      </Card>

      <Section title="网卡">
        <AutoTable rows={adapters} emptyState="没有网卡数据" />
      </Section>
      <Section title="路由表（前 40 条）">
        <AutoTable rows={info.Routes} emptyState="没有路由数据" />
      </Section>
    </VStack>
  );
}

export function StoragePage() {
  const { data, loading, error, reload } = useToolData('storage', {}, 5000);
  const info = data?.data || {};
  if (loading || error) return <LoadingOrError loading={loading} error={error} label="正在读取存储信息…" onRetry={reload} />;
  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>存储</Heading>
        <Text type="supporting" color="secondary" as="p">
          {info.Computer ? `${info.Computer} · ` : ''}磁盘、卷与卷影副本。
        </Text>
      </div>
      <Section title="磁盘">
        <AutoTable rows={info.Disks} />
      </Section>
      <Section title="卷">
        <AutoTable rows={info.Volumes} />
      </Section>
      <Section title="卷影副本">
        <AutoTable rows={info.Snapshots} />
      </Section>
    </VStack>
  );
}

export function UpdatesPage() {
  const toast = useToast();
  const [info, setInfo] = useState({});
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState('');
  const [selectedKeys, setSelectedKeys] = useState(() => new Set());

  const load = async (force = false, silent = false) => {
    if (!silent) setLoading(true);
    try {
      const payload = await getTool('updates', force ? { force: 1 } : {});
      setInfo(payload.data || {});
      setError('');
    } catch (e) {
      setError(e.message || String(e));
    } finally {
      if (!silent) setLoading(false);
    }
  };

  useEffect(() => {
    load();
  }, []);

  usePolling(() => load(false, true), 30000);

  const items = info.Items || [];
  const { selectionConfig, selectionState } = useTableSelectionState({
    data: items,
    idKey: 'Index',
    selectedKeys,
    setSelectedKeys,
    getRowLabel: (row) => row.Title,
  });
  const selectionPlugin = useTableSelection(selectionConfig);

  const install = async () => {
    const selected = items.filter((row) => selectionState.selectedKeys.has(String(row.Index)) || selectionState.selectedKeys.has(row.Index));
    if (!selected.length) return;
    if (!window.confirm(`确定安装选中的 ${selected.length} 个更新？可能需要重启。`)) return;
    setBusy('install');
    try {
      const result = await toolAction('update-install', {
        indexes: selected.map((row) => row.Index).join(','),
      });
      toast({ body: result.message || '安装完成' });
      await load();
    } catch (e) {
      toast({ body: e.message || String(e), type: 'error', isAutoHide: false });
    } finally {
      setBusy('');
    }
  };

  const columns = [
    { key: 'Index', header: '编号' },
    { key: 'Title', header: '标题' },
    { key: 'Kb', header: 'KB' },
    { key: 'SizeMB', header: '大小 MB' },
    { key: 'Severity', header: '级别' },
  ];

  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>更新</Heading>
        <Text type="supporting" color="secondary" as="p">
          自动更新：{info.Auto || '—'} · 上次检查变更：{info.LastChange || '—'}
        </Text>
      </div>
      <Toolbar
        label="更新操作"
        endContent={
          <Button label="重新检查" variant="primary" isLoading={loading} onClick={() => load(true)} />
        }
      />
      {info.Error || error ? (
        <Card variant="red" padding={3}>
          <Text type="supporting">{info.Error || error}</Text>
        </Card>
      ) : null}
      {selectionState.hasSelection ? (
        <TableSelectionToolbar
          selection={selectionState}
          renderSelectionLabel={(count) => `已选 ${count} 个更新`}
          clearLabel="清除选择"
          startContent={
            <Button
              label="安装选中更新"
              variant="primary"
              isLoading={busy === 'install'}
              onClick={install}
            />
          }
        />
      ) : null}
      {loading && items.length === 0 ? (
        <Card padding={6} elevation="low">
          <VStack gap={3} hAlign="center">
            <Spinner size="lg" label="正在检查更新…" />
          </VStack>
        </Card>
      ) : (
        <Table
          data={items}
          columns={columns}
          idKey="Index"
          plugins={{ selection: selectionPlugin }}
          density="compact"
          hasHover
          emptyState="没有待安装的更新"
        />
      )}
    </VStack>
  );
}

const stores = [
  { value: 'My', label: '个人 My' },
  { value: 'Root', label: '受信任的根 Root' },
  { value: 'CA', label: '中间 CA' },
  { value: 'TrustedPeople', label: '受信任人 TrustedPeople' },
];

export function CertificatesPage() {
  const [store, setStore] = useState('My');
  const { data, loading, error, reload } = useToolData('certificates', { store }, 30000);
  const info = data?.data || {};
  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>证书</Heading>
        <Text type="supporting" color="secondary" as="p">
          LocalMachine 证书存储浏览，以及 30 天内到期的证书。
        </Text>
      </div>
      <Toolbar
        label="证书存储"
        startContent={
          <Selector
            label="存储"
            options={stores}
            value={store}
            onChange={(value) => setStore(value || 'My')}
            width={220}
          />
        }
        endContent={<Button label="刷新" onClick={reload} isLoading={loading} />}
      />
      {loading || error ? (
        <LoadingOrError loading={loading} error={error} label="正在读取证书…" onRetry={reload} />
      ) : (
        <>
          <Section title={`${info.Store || store}（${(info.Items || []).length}）`}>
            <AutoTable rows={info.Items} emptyState="这个存储里没有证书" />
          </Section>
          <Section title={`30 天内到期（${(info.Expiring || []).length}）`}>
            <AutoTable rows={info.Expiring} emptyState="没有临近到期的证书" />
          </Section>
        </>
      )}
    </VStack>
  );
}
