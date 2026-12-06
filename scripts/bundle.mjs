import { build } from 'esbuild';
import { mkdir, copyFile, writeFile } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';

const app = 'dist/MCP Hub.app/Contents';
execFileSync('cargo', ['build', '--locked', '--release'], { stdio: 'inherit' });
await mkdir(app + '/MacOS', { recursive: true });
await mkdir(app + '/Resources', { recursive: true });
await copyFile('target/release/mcp-hub', app + '/MacOS/mcp-hub');
await build({
  entryPoints: ['broker/main.mjs'],
  platform: 'node',
  mainFields: ['module', 'main'],
  target: 'node22',
  bundle: true,
  format: 'cjs',
  outfile: app + '/Resources/broker.cjs',
  minify: true,
  legalComments: 'eof',
});
await writeFile(
  app + '/Info.plist',
  `<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>local.mcp-hub.desktop</string>
<key>CFBundleExecutable</key><string>mcp-hub</string>
<key>CFBundleName</key><string>MCP Hub</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>\n`,
);
execFileSync(
  '/usr/bin/codesign',
  ['--force', '--sign', '-', 'dist/MCP Hub.app'],
  { stdio: 'inherit' },
);
