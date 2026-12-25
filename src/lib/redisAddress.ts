export interface Endpoint { host: string; port: string }

// Keep the existing SavedConnection.url wire format, including distinct seed ports.
export function joinEndpoints(nodes: Endpoint[]): string {
  return nodes.map(({ host, port }) => {
    const h = host.trim();
    if (!h || /[@/?#]/.test(h)) return '';
    return (h.includes(':') && !h.startsWith('[') ? '[' + h + ']' : h) + ':' + port.trim();
  }).filter(Boolean).join(',');
}

export function parseRedisAddress(input: string, defaultPort = '6379') {
  const text = input.trim();
  const uri = text.match(/^(rediss?):\/\/(?:([^:@/]*)(?::([^@/]*))?@)?([^/?#]+)(?:\/(\d+))?\/?$/i);
  const raw = uri?.[4] ?? text;
  if (!raw || /[\/@?#\\]/.test(raw)) throw new Error('请输入主机名或有效的 Redis URI');
  const nodes = raw.split(/\s*,\s*|\s+/).map((part): Endpoint => {
    const ipv6 = part.match(/^\[([^\]]+)\](?::(.*))?$/);
    const single = part.match(/^([^:]+)(?::(.*))?$/);
    const bareV6 = !ipv6 && part.indexOf(':') !== part.lastIndexOf(':');
    const host = bareV6 ? part : (ipv6 ?? single)?.[1] ?? '';
    const port = bareV6 ? defaultPort : (ipv6 ?? single)?.[2] ?? defaultPort;
    if (!host || /[\[\]]/.test(host) || (ipv6 && !host.includes(':'))) throw new Error('主机地址格式有误');
    if (host.includes(':')) {
      try { new URL('http://[' + host + ']/'); }
      catch { throw new Error('IPv6 地址格式有误，带端口时请使用 [地址]:端口'); }
    }
    return { host, port };
  });
  try {
    return {
      nodes, tls: uri?.[1].toLowerCase() === 'rediss', db: uri?.[5],
      username: uri?.[2] ? decodeURIComponent(uri[2]) : undefined,
      password: uri?.[3] ? decodeURIComponent(uri[3]) : undefined,
    };
  } catch {
    throw new Error('Redis URI 编码有误');
  }
}

export function validPort(value: string) {
  return /^\d{1,5}$/.test(value.trim()) && Number(value) >= 1 && Number(value) <= 65535;
}

/** 首页只展示、复制节点地址，旧版 URI 中的凭据不进入提示或剪贴板。 */
export function connectionCardAddress(name: string, url: string) {
  const label = name.trim();
  const alias = label !== url.trim() && !/^rediss?:\/\//i.test(label) ? label : '';
  try {
    const { nodes } = parseRedisAddress(url);
    if (nodes.every(n => validPort(n.port))) {
      const address = joinEndpoints(nodes);
      const hosts = nodes.map(n => n.host).join(', ');
      const ports = [...new Set(nodes.map(n => n.port))].join(', ');
      // 未命名连接保存时会使用第一个 host:port 作为名称。
      const custom = alias && alias !== address && alias !== joinEndpoints([nodes[0]]) && alias !== nodes[0].host;
      return {
        title: custom ? alias : hosts,
        subtitle: custom ? hosts : '',
        ports, address,
        tooltip: [custom ? alias : '', address, '点击复制完整地址'].filter(Boolean).join('\n'),
      };
    }
  } catch {
    // 旧配置无法解析时仍允许用户从卡片进入工作区。
  }
  return { title: alias || '未命名连接', subtitle: '', ports: '', address: '', tooltip: '请检查连接地址' };
}
