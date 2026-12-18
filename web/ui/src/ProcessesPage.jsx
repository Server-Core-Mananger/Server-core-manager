import React from 'react';
import TablePage from './TablePage.jsx';

const columns = [
  { key: 'Name', header: '进程' },
  { key: 'Id', header: 'PID' },
  { key: 'CpuSec', header: 'CPU 秒' },
  { key: 'MemMB', header: '内存 MB' },
  { key: 'Start', header: '启动时间' },
];

export default function ProcessesPage() {
  return (
    <TablePage
      slug="processes"
      title="进程"
      description="按内存占用排序的前 300 个进程。勾选后可结束进程，系统关键进程会被拒绝。"
      searchPlaceholder="按进程名 / PID 筛选"
      columns={columns}
      rowKey="Id"
      refreshMs={3000}
      actions={[
        {
          label: '结束进程',
          op: 'proc-kill',
          variant: 'destructive',
          confirm: '确定结束选中的进程？系统关键进程会被拒绝。',
          getArgs: (row) => ({ id: row.Id }),
        },
      ]}
    />
  );
}
