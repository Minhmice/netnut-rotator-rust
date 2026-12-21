import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import type * as TypeScript from 'typescript';

const legacy = fileURLToPath(new URL('../../../proxy-checker/', import.meta.url));
const requireLegacy = createRequire(resolve(legacy, 'package.json'));
const ts: typeof TypeScript = requireLegacy('typescript');

type Account = {
  id: string;
  isActive: boolean;
  sessionPercentage: number;
  weeklyPercentage: number;
  resetAt: string | null;
  thresholdPercentage: number;
  quotaAvailable?: boolean;
  lastError?: string;
};

type Plan = { activations: string[]; deactivations: string[] };

function extract(file: string, names: string[]) {
  const source = ts.createSourceFile(file, readFileSync(resolve(legacy, file), 'utf8'), ts.ScriptTarget.Latest, true);
  return names.map(name => {
    const declaration = source.statements.find(statement =>
      ts.isFunctionDeclaration(statement) ? statement.name?.text === name :
        ts.isVariableStatement(statement) && statement.declarationList.declarations.some(d => d.name.getText(source) === name),
    );
    if (!declaration) throw new Error(`Missing legacy declaration: ${name}`);
    return declaration.getText(source).replace(/^export /, '');
  }).join('\n');
}

// Execute only the original pure declarations, never the server module or its imports.
function loadPlanner(): (accounts: Account[], options: { allEndpointsReadable: boolean }) => Plan {
  const policy = extract('src/lib/types.ts', ['ROTATION_POLICY']);
  const planner = extract('src/server/antigravity-rotator.ts', [
    'quotaAvailable', 'byResetThenId', 'needsReplacement', 'retainedAccounts', 'computeRotationPlan',
  ]);
  return new Function(`${ts.transpileModule(`${policy}\n${planner}`, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText}\nreturn computeRotationPlan;`)();
}

function account(id: string, isActive: boolean, sessionPercentage: number, extra: Partial<Account> = {}): Account {
  return { id, isActive, sessionPercentage, weeklyPercentage: 99, resetAt: null, thresholdPercentage: 5, ...extra };
}

if (process.argv[2] === '--fixtures') {
  const healthy = account('healthy', true, 75);
  const old = account('old', true, 0);
  const standby = account('new', false, 60);
  const cases: Record<string, Account[]> = {
    'no-spare': [healthy, old],
    'standby-20': [healthy, old, account('new', false, 20)],
    'standby-20-1': [healthy, old, account('new', false, 20.1)],
    'healthy': [healthy, account('old', true, 11, { thresholdPercentage: 10 }), standby],
    'threshold-5': [healthy, account('old', true, 5), standby],
    'threshold-10': [healthy, account('old', true, 10, { thresholdPercentage: 10 }), standby],
    'unknown-quota': [healthy, account('old', true, 0, { quotaAvailable: false }), standby],
    'vacant-unknown': [account('old', true, 0, { quotaAvailable: false }), standby],
    'ranking-tie': [healthy, old, account('none', false, 80),
      account('late', false, 80, { resetAt: '2026-12-22T05:00:00Z' }),
      account('z', false, 80, { resetAt: '2026-12-22T04:00:00Z' }),
      account('a', false, 80, { resetAt: '2026-12-22T04:00:00Z', weeklyPercentage: 0 }),
      account('lower', false, 79, { resetAt: '2026-12-22T03:00:00Z' })],
  };
  for (const [name, accounts] of Object.entries(cases)) {
    const input = accounts.map(({ resetAt, ...account }) => ({ ...account, resetAtMs: resetAt === null ? null : Date.parse(resetAt) }));
    console.log(JSON.stringify({ name, args: [], stdin: JSON.stringify(input) }));
  }
} else {
  const input: (Omit<Account, 'resetAt'> & { resetAtMs: number | null })[] = JSON.parse(readFileSync(0, 'utf8'));
  const accounts = input.map(({ resetAtMs, ...account }) => ({ ...account, resetAt: resetAtMs === null ? null : new Date(resetAtMs).toISOString() }));
  const plan = loadPlanner()(accounts, { allEndpointsReadable: true });
  console.log(JSON.stringify({ activations: plan.activations, deactivations: plan.deactivations }));
}
