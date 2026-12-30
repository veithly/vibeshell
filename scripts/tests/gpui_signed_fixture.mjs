// Ephemeral test signer. Only a verification key leaves this process.
import { createHash, generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const [dir, platform, name] = process.argv.slice(2);
const { publicKey, privateKey } = generateKeyPairSync('ed25519');
const id = randomBytes(8);
const payload = Buffer.from('Disposable GPUI archive fixture');
const comment = `file:${name}`;
const signature = sign(null, createHash('blake2b512').update(payload).digest(), privateKey);
const binding = sign(null, Buffer.concat([signature, Buffer.from(comment)]), privateKey);
const packet = (algorithm, bytes) =>
  Buffer.concat([Buffer.from(algorithm), id, bytes]).toString('base64');
const path = join(dir, name);
writeFileSync(path, payload, { flag: 'wx' });
writeFileSync(`${path}.minisig`, [
  'untrusted comment: disposable test',
  packet('ED', signature),
  `trusted comment: ${comment}`,
  binding.toString('base64'),
  '',
].join('\n'), { flag: 'wx' });
execFileSync(process.execPath, [
  fileURLToPath(new URL('../generate-gpui-latest-json.js', import.meta.url)),
  dir, '99.0.0', 'v99.0.0', 'veithly/vibeshell',
], { env: { REQUIRED_GPUI_UPDATER_PLATFORMS: platform } });
const key = Buffer.from(publicKey.export({format: 'jwk'}).x, 'base64url');
process.stdout.write(packet('Ed', key));
