import React, { useMemo } from 'react';
import { Table } from '@astryxdesign/core/Table';

export default function AutoTable({ rows, maxColumns = 8, emptyState = '没有数据' }) {
  const data = useMemo(
    () => (Array.isArray(rows) ? rows : []).map((row, index) => ({ ...row, __row: index })),
    [rows]
  );

  const columns = useMemo(() => {
    if (!data.length) return [];
    return Object.keys(data[0])
      .filter((key) => key !== '__row')
      .slice(0, maxColumns)
      .map((key) => ({ key, header: key }));
  }, [data, maxColumns]);

  if (!data.length) {
    return <Table data={[]} columns={[]} idKey="__row" emptyState={emptyState} />;
  }

  return (
    <Table
      data={data}
      columns={columns}
      idKey="__row"
      density="compact"
      hasHover
      textOverflow="truncate"
      emptyState={emptyState}
    />
  );
}
