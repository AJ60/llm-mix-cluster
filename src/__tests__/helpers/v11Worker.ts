import net, { type Server } from 'node:net';
import assert from 'node:assert/strict';
import { decodeV11Request, encodeV11Reply } from '../../domain/clusterAuth.ts';

const SECRET = 'clusterd-default-hmac-key';

export interface V11Listener {
  server: Server;
  port: number;
  sockets: Set<net.Socket>;
}

export function makeV11Listener(): Promise<V11Listener> {
  return new Promise((resolve) => {
    const sockets = new Set<net.Socket>();
    const server: Server = net.createServer((socket) => {
      sockets.add(socket);
      socket.on('close', () => sockets.delete(socket));
      socket.on('error', () => {});
      socket.setTimeout(10_000, () => socket.destroy());
      socket.on('end', () => socket.destroy());
      let pending = Buffer.alloc(0);
      socket.on('data', (chunk: Buffer) => {
        pending = Buffer.concat([pending, chunk]);
        while (pending.length >= 32 && pending.subarray(0, 4).toString('ascii') === 'N11C') {
          const nonce = decodeV11Request(SECRET, new Uint8Array(pending.subarray(0, 32)));
          if (!nonce) {
            socket.end();
            return;
          }
          socket.write(Buffer.from(encodeV11Reply(SECRET, nonce, 2048, 4, 0, 0)));
          pending = pending.subarray(32);
        }
        while (pending.length >= 8 && pending.subarray(0, 4).toString('ascii') === 'BWPR') {
          const length = pending.readUInt32LE(4);
          if (pending.length < 8 + length) return;
          const header = Buffer.alloc(8);
          header.write('BWOK', 0, 'ascii');
          header.writeUInt32LE(length, 4);
          socket.write(Buffer.concat([header, pending.subarray(8, 8 + length)]));
          pending = pending.subarray(8 + length);
        }
      });
    });
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      if (!address || typeof address === 'string') throw new Error('no port');
      resolve({ server, port: address.port, sockets });
    });
  });
}

export async function registerWorker(baseUrl: string, id: string, rpcPort: number) {
  const res = await fetch(`${baseUrl}/api/cluster/nodes/register`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      id,
      label: `Worker ${id}`,
      osType: 'android',
      ip: '127.0.0.1',
      rpcPort,
      linkType: 'USB-C Tunnel',
      totalRamMb: 8192,
      availableRamMb: 4096,
    }),
  });
  const text = await res.text();
  assert.equal(res.status, 200, `register ${id} failed: ${text}`);
  const body = JSON.parse(text);
  assert.equal(body.ok, true);
  return body;
}
