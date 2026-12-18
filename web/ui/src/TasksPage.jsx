import React from 'react';
import TablePage from './TablePage.jsx';

const columns = [
  { key: 'Name', header: '任务名' },
  { key: 'Path', header: '路径' },
  { key: 'State', header: '状态' },
  { key: 'LastRun', header: '上次运行' },
  { key: 'NextRun', header: '下次运行' },
  { key: 'LastResult', header: '上次结果' },
];

const keyOf = (row) => `${row.Path || ''}|${row.Name || ''}`;

export default function TasksPage() {
  return (
    <TablePage
      slug="tasks"
      title="计划任务"
      description="系统计划任务列表。勾选任务后可运行、停止、启用或禁用。"
      searchPlaceholder="按任务名 / 路径筛选"
      columns={columns}
      rowKey={keyOf}
      refreshMs={10000}
      actions={[
        { label: '运行', op: 'task-run', variant: 'primary', getArgs: (row) => ({ name: row.Name, path: row.Path }) },
        { label: '停止', op: 'task-stop', getArgs: (row) => ({ name: row.Name, path: row.Path }) },
        { label: '启用', op: 'task-enable', getArgs: (row) => ({ name: row.Name, path: row.Path }) },
        { label: '禁用', op: 'task-disable', getArgs: (row) => ({ name: row.Name, path: row.Path }) },
      ]}
    />
  );
}
