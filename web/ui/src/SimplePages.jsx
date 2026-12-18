import React from 'react';
import { Badge } from '@astryxdesign/core/Badge';
import TablePage from './TablePage.jsx';

export function AccountsPage() {
  return (
    <TablePage
      slug="accounts"
      title="用户和组"
      description="本机本地账户。密码、启用/禁用等写操作稍后接入新界面，当前先提供查看与筛选。"
      searchPlaceholder="按用户名 / 描述筛选"
      columns={[
        { key: 'Name', header: '用户名' },
        {
          key: 'Enabled',
          header: '已启用',
          renderCell: (row) => (
            <Badge label={row.Enabled ? '是' : '否'} variant={row.Enabled ? 'success' : 'neutral'} />
          ),
        },
        { key: 'LastLogon', header: '上次登录' },
        { key: 'Groups', header: '所属组' },
        { key: 'Description', header: '描述' },
      ]}
      rowKey="Name"
    />
  );
}

export function AppsPage() {
  return (
    <TablePage
      slug="apps"
      title="已装应用"
      description="从注册表 Uninstall 读取的程序清单（最多 600 条）。卸载仍建议在旧版页面查看命令后手动执行。"
      searchPlaceholder="按名称 / 发布者筛选"
      columns={[
        { key: 'Name', header: '名称' },
        { key: 'Version', header: '版本' },
        { key: 'Publisher', header: '发布者' },
        { key: 'InstallDate', header: '安装日期' },
      ]}
      rowKey={(row) => `${row.Name}|${row.Version}|${row.Publisher}`}
    />
  );
}

export function RolesPage() {
  return (
    <TablePage
      slug="roles"
      title="角色与功能"
      description="Server 角色与功能列表。勾选后可安装或移除，需要管理员权限。"
      searchPlaceholder="按角色名筛选"
      columns={[
        { key: 'Name', header: '名称' },
        { key: 'DisplayName', header: '显示名' },
        {
          key: 'Installed',
          header: '状态',
          renderCell: (row) => (
            <Badge label={row.Installed ? '已安装' : '未安装'} variant={row.Installed ? 'success' : 'neutral'} />
          ),
        },
      ]}
      rowKey="Name"
      refreshMs={15000}
      actions={[
        { label: '安装', op: 'role-install', variant: 'primary', getArgs: (row) => ({ name: row.Name }) },
        { label: '移除', op: 'role-remove', variant: 'destructive', confirm: '确定移除选中的角色/功能？', getArgs: (row) => ({ name: row.Name }) },
      ]}
    />
  );
}
