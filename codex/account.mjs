// Opt-in display only. Never use an unverified claim for authorization.
import { readFileSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { displayLabel, sanitizeDisplayText } from '../src/utils/sanitize.ts';

function readEmail(file) {
  const auth = JSON.parse(readFileSync(file, 'utf8'));
  if (auth.auth_mode !== 'chatgpt') return '';
  const parts = auth.tokens?.id_token?.split('.');
  if (parts?.length !== 3 || !parts[1]) return '';
  const {email} = JSON.parse(Buffer.from(parts[1], 'base64url').toString('utf8'));
  if (typeof email !== 'string' || email.length > 254 || !/^[^\s@]+@[^\s@]+$/.test(email)) return '';
  return sanitizeDisplayText(email) === email ? email : '';
}

// Cache only the email, never the token. Recheck the file on every update, including atomic replacements.
let cached;
export function accountLabel(display, home = process.env.CODEX_HOME || join(homedir(), '.codex')) {
  if (!display.showAuth || !display.showAuthUser) return '';
  try {
    const file = join(home, 'auth.json');
    const stat = statSync(file, {bigint:true});
    if (!stat.isFile() || stat.size > 1024n * 1024n) return '';
    const version = [file, stat.dev, stat.ino, stat.ctimeNs, stat.size].join(':');
    if (cached?.version !== version) cached = {version, email:readEmail(file)};
    const name = display.authUserFullEmail ? cached.email : cached.email.split('@')[0];
    return displayLabel(name, display.authUserLength || 254, '…');
  } catch {
    // Signed out, unreadable credentials or an unsupported format. Do not log auth data.
    cached = undefined;
    return '';
  }
}
