import { describe, it, expect } from 'vitest';
import { parseRedisAddress, joinEndpoints, validPort } from '../../src/lib/redisAddress';

describe('连接地址', () => {
  it('独立主机、默认端口和手工端口', () => {
    expect(parseRedisAddress('localhost').nodes).toEqual([{host:'localhost', port:'6379'}]);
    expect(joinEndpoints(parseRedisAddress('localhost', '6380').nodes)).toBe('localhost:6380');
    expect(joinEndpoints(parseRedisAddress('redis://host:1234').nodes)).toBe('host:1234');
  });
  it('从 URI 分离凭据、数据库和 TLS，地址不含密码', () => {
    const info = parseRedisAddress('rediss://u%40x:p%2Fa%3Ass@redis.local:6380/7');
    expect(info).toMatchObject({ username:'u@x', password:'p/a:ss', db:'7', tls:true });
    expect(joinEndpoints(info.nodes)).toBe('redis.local:6380');
  });
  it('IPv6、多节点和独立端口往返一致', () => {
    const nodes = parseRedisAddress('host:6001, [::1]:6002, 2001:db8::1').nodes;
    expect(joinEndpoints(nodes)).toBe('host:6001,[::1]:6002,[2001:db8::1]:6379');
    expect(parseRedisAddress(joinEndpoints(nodes)).nodes).toEqual(nodes);
  });
  it('拒绝无效格式和越界端口', () => {
    for (const input of ['http://localhost', '[::1', 'a:b:c', 'host,', 'user@host']) {
      expect(() => parseRedisAddress(input)).toThrow();
    }
    for (const port of ['', '-1', '0', '1.2', '1e2', '65536', '6379x']) expect(validPort(port)).toBe(false);
    for (const port of ['1', '65535']) expect(validPort(port)).toBe(true);
  });
});
