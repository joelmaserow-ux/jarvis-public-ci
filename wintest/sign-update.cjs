#!/usr/bin/env node
// Signs a Skydive app update. Usage: sign-update.cjs <version> <app-zip> [--out DIR] [--key FILE]
// Default out = C:/feed (served at <feed url>/latest.json)
// Default key = C:/feed.key (ed25519; created on first use; the relay never reads it).
'use strict';
const fs = require('fs'), path = require('path'), crypto = require('crypto');
const a = process.argv.slice(2); const opt = (n, d) => { const i = a.indexOf(n); return i >= 0 ? a[i + 1] : d; };
const [version, zip] = a.filter((x, i) => !x.startsWith('--') && !(i > 0 && a[i - 1].startsWith('--')));
if (!/^\d+\.\d+\.\d+$/.test(version || '') || !zip) { console.error('usage: sign-update.cjs <x.y.z> <app.zip> [--out DIR] [--key FILE]'); process.exit(2); }
const OUT = opt('--out', 'C:/feed'), KEYF = opt('--key', 'C:/feed.key');
fs.mkdirSync(OUT, { recursive: true, mode: 0o755 });
if (!fs.existsSync(KEYF)) {
  const { privateKey, publicKey } = crypto.generateKeyPairSync('ed25519');
  fs.writeFileSync(KEYF, privateKey.export({ type: 'pkcs8', format: 'pem' }), { mode: 0o600 });
  fs.writeFileSync(KEYF + '.pub.hex', publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('hex') + '\n');
}
const key = crypto.createPrivateKey(fs.readFileSync(KEYF));
const data = fs.readFileSync(zip);
const file = `app-${version}.zip`;
const manifest = JSON.stringify({ v: 1, version, file, size: data.length, sha256: crypto.createHash('sha256').update(data).digest('hex'), created: new Date().toISOString() });
const sig = crypto.sign(null, Buffer.concat([Buffer.from('skydive-update-v1\n'), Buffer.from(manifest)]), key).toString('base64');
fs.writeFileSync(path.join(OUT, file), data);
const tmp = path.join(OUT, '.latest.tmp'); fs.writeFileSync(tmp, JSON.stringify({ manifest, sig })); fs.renameSync(tmp, path.join(OUT, 'latest.json'));
console.log(`signed ${version}: ${file} ${data.length} bytes sha256 ${JSON.parse(manifest).sha256}`);
