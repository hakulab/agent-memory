import type { ExtensionAPI } from '@oh-my-pi/pi-coding-agent';

interface SessionStartOutput {
  readonly context?: string;
  readonly notice?: string;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function parseSessionStartOutput(stdout: string): SessionStartOutput {
  const trimmed = stdout.trim();
  if (trimmed.length === 0) {
    return {};
  }

  const parsed: unknown = JSON.parse(trimmed);
  if (!isRecord(parsed)) {
    return {};
  }

  const context = typeof parsed['context'] === 'string' ? parsed['context'] : undefined;
  const notice = typeof parsed['notice'] === 'string' ? parsed['notice'] : undefined;
  return {
    ...(context !== undefined && context.length > 0 ? { context } : {}),
    ...(notice !== undefined && notice.length > 0 ? { notice } : {}),
  };
}

export default function (pi: ExtensionAPI): void {
  pi.on('session_start', async (_event, ctx) => {
    try {
      const run = await pi.exec('agent-memory', [
        '--cwd',
        ctx.cwd,
        'hook',
        'omp',
        '--event',
        'session-start',
      ]);
      if (run.code !== 0) {
        return;
      }

      const { context, notice } = parseSessionStartOutput(run.stdout);
      if (context !== undefined) {
        pi.sendMessage(
          {
            customType: 'agent-memory',
            content: context,
            display: false,
          },
          {
            triggerTurn: false,
          },
        );
      }
      if (notice !== undefined && ctx.hasUI) {
        ctx.ui.notify(notice, 'info');
      }
    } catch {
      // Never block session startup if the memory hook fails.
    }
  });

  pi.on('session_shutdown', async (_event, ctx) => {
    try {
      await pi.exec('agent-memory', ['--cwd', ctx.cwd, 'hook', 'omp', '--event', 'session-end']);
    } catch {
      // Never block session shutdown if the memory hook fails.
    }
  });
}
