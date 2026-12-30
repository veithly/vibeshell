/**
 * Command completion data source for terminal autocomplete functionality.
 * Contains common shell commands, their descriptions, and subcommands.
 */
import catalog from './completionCatalog.json';
import type { ThemeDefinition } from '../../stores/settingsStore';

/**
 * Represents a command suggestion with metadata.
 */
export interface CommandSuggestion {
  /** The command or subcommand text */
  text: string;
  /** Optional description of what the command does */
  description?: string;
  /** Command category for grouping */
  category: CommandCategory;
  /** Subcommands available for this command */
  subcommands?: string[];
  /** Whether this suggestion completes the command itself or an argument/subcommand */
  completionType?: 'command' | 'subcommand';
}

/**
 * Categories for organizing commands.
 */
export type CommandCategory =
  | 'navigation'
  | 'file'
  | 'text'
  | 'system'
  | 'network'
  | 'vcs'
  | 'container'
  | 'package'
  | 'misc';

/**
 * Category display information.
 */
export const categoryInfo: Record<CommandCategory, { label: string }> = {
  navigation: { label: 'Navigation' },
  file: { label: 'Files' },
  text: { label: 'Text' },
  system: { label: 'System' },
  network: { label: 'Network' },
  vcs: { label: 'Git' },
  container: { label: 'Container' },
  package: { label: 'Package' },
  misc: { label: 'Misc' },
};

/**
 * Key of a theme color used to render each category's accent, so category
 * badges follow the active theme instead of hardcoded hex values.
 */
export const categoryThemeColor = {
  navigation: 'accent',
  file: 'green',
  text: 'yellow',
  system: 'red',
  network: 'cyan',
  vcs: 'orange',
  container: 'magenta',
  package: 'cyan',
  misc: 'fgDark',
} as const satisfies Record<CommandCategory, keyof ThemeDefinition['colors']>;

/**
 * Common shell commands with descriptions and categories.
 */
export const commonCommands = catalog.commands as CommandSuggestion[];

export interface CommandCompletionContext {
  /** The current shell segment after the last command separator (&&, ||, |, ;) */
  segment: string;
  /** Tokens parsed from the current segment, excluding shell quotes */
  tokens: string[];
  /** The command token used for subcommand/option lookup */
  commandName: string;
  /** The token currently being edited */
  currentToken: string;
  /** Whether the current token is the command executable position */
  isCommandPosition: boolean;
}

const COMMAND_WRAPPERS = new Set(catalog.wrappers);

function isWhitespace(char: string): boolean {
  return /\s/.test(char);
}

function getActiveSegment(input: string): string {
  let quote: '"' | "'" | null = null;
  let escaping = false;
  let start = 0;

  for (let index = 0; index < input.length; index++) {
    const char = input[index];

    if (escaping) {
      escaping = false;
      continue;
    }

    if (char === '\\' && quote !== "'") {
      escaping = true;
      continue;
    }

    if ((char === '"' || char === "'") && quote === null) {
      quote = char;
      continue;
    }

    if (char === quote) {
      quote = null;
      continue;
    }

    if (quote !== null) {
      continue;
    }

    if (char === ';' || char === '|') {
      start = index + 1;
      continue;
    }

    if (char === '&' && input[index + 1] === '&') {
      start = index + 2;
      index++;
    }
  }

  return input.slice(start);
}

function tokenizeShellSegment(segment: string): string[] {
  const tokens: string[] = [];
  let current = '';
  let quote: '"' | "'" | null = null;
  let escaping = false;

  for (let index = 0; index < segment.length; index++) {
    const char = segment[index];

    if (escaping) {
      current += char;
      escaping = false;
      continue;
    }

    if (char === '\\' && quote !== "'") {
      escaping = true;
      continue;
    }

    if ((char === '"' || char === "'") && quote === null) {
      quote = char;
      continue;
    }

    if (char === quote) {
      quote = null;
      continue;
    }

    if (quote === null && isWhitespace(char)) {
      if (current) {
        tokens.push(current);
        current = '';
      }
      continue;
    }

    current += char;
  }

  if (current) {
    tokens.push(current);
  }

  return tokens;
}

function resolveCommandIndex(tokens: string[]): number {
  let index = 0;

  while (index < tokens.length && COMMAND_WRAPPERS.has(tokens[index])) {
    index++;

    while (index < tokens.length && tokens[index].startsWith('-')) {
      const option = tokens[index];
      index++;

      if (['-u', '--user', '-g', '--group', '-n'].includes(option) && index < tokens.length) {
        index++;
      }
    }

    while (tokens[index]?.includes('=')) {
      index++;
    }
  }

  return index;
}

/**
 * Parse a shell input line into the part relevant for command completion.
 * This is intentionally lightweight: it respects common quoting/escaping and
 * command separators without trying to become a full shell parser.
 */
export function getCommandCompletionContext(input: string): CommandCompletionContext {
  const segment = getActiveSegment(input);
  const tokens = tokenizeShellSegment(segment);
  const hasTrailingWhitespace = /\s$/.test(segment);

  if (tokens.length === 0) {
    return {
      segment,
      tokens,
      commandName: '',
      currentToken: '',
      isCommandPosition: true,
    };
  }

  const commandIndex = resolveCommandIndex(tokens);
  const commandName = tokens[commandIndex] ?? '';
  const currentToken = hasTrailingWhitespace ? '' : tokens[tokens.length - 1] ?? '';
  const isCommandPosition = commandIndex >= tokens.length || (!hasTrailingWhitespace && tokens.length - 1 <= commandIndex);

  return {
    segment,
    tokens,
    commandName,
    currentToken,
    isCommandPosition,
  };
}

export function getCompletionQuery(input: string): string {
  return getCommandCompletionContext(input).currentToken;
}

function sortByPrefixThenAlpha<T extends { text: string }>(items: T[], query: string): T[] {
  const lowerQuery = query.toLowerCase();

  return items.sort((a, b) => {
    const aText = a.text.toLowerCase();
    const bText = b.text.toLowerCase();
    const aStarts = lowerQuery === '' || aText.startsWith(lowerQuery);
    const bStarts = lowerQuery === '' || bText.startsWith(lowerQuery);

    if (aStarts !== bStarts) {
      return aStarts ? -1 : 1;
    }

    return a.text.localeCompare(b.text);
  });
}

/**
 * Get command suggestions based on input prefix.
 * @param input - The current input text
 * @param maxResults - Maximum number of results to return
 * @returns Array of matching command suggestions
 */
export function getCommandSuggestions(input: string, maxResults = 10): CommandSuggestion[] {
  const trimmedInput = input.trim();

  if (!trimmedInput) {
    return [];
  }

  const context = getCommandCompletionContext(input);
  const query = context.currentToken.toLowerCase();

  if (!context.isCommandPosition && context.commandName) {
    const cmd = commonCommands.find(c => c.text === context.commandName.toLowerCase());
    if (cmd?.subcommands) {
      const allowContainsMatch = query.length >= 2;
      const matchingSubcommands = cmd.subcommands
        .filter((sub) => {
          const lowerSub = sub.toLowerCase();
          return query === '' || lowerSub.startsWith(query) || (allowContainsMatch && lowerSub.includes(query));
        })
        .map(sub => ({
          text: sub,
          description: `${context.commandName} ${sub}`,
          category: cmd.category,
          completionType: 'subcommand' as const,
        }))
        .slice(0, maxResults);

      if (matchingSubcommands.length > 0) {
        return sortByPrefixThenAlpha(matchingSubcommands, query).slice(0, maxResults);
      }
    }
    return [];
  }

  const commandInput = context.currentToken.toLowerCase();

  const exactStartMatches = commonCommands.filter(cmd =>
    cmd.text.toLowerCase().startsWith(commandInput)
  );

  const containsMatches = commandInput.length >= 2
    ? commonCommands.filter(cmd =>
      !cmd.text.toLowerCase().startsWith(commandInput) &&
      cmd.text.toLowerCase().includes(commandInput)
    )
    : [];

  return [...exactStartMatches, ...containsMatches].slice(0, maxResults);
}

/**
 * Get suggestions from command history.
 * @param history - Array of previously executed commands
 * @param input - The current input text
 * @param maxResults - Maximum number of results to return
 * @returns Array of matching history entries
 */
export function getHistorySuggestions(
  history: string[],
  input: string,
  maxResults = 5
): string[] {
  const trimmedInput = input.trim().toLowerCase();

  if (!trimmedInput) {
    return [];
  }

  // Filter history entries that start with the input
  // Use a Set to deduplicate and preserve most recent order
  const seen = new Set<string>();
  const matches: string[] = [];

  // Iterate in reverse to get most recent first
  for (let i = history.length - 1; i >= 0 && matches.length < maxResults; i--) {
    const entry = history[i];
    const entryLower = entry.toLowerCase();

    if (entryLower.startsWith(trimmedInput) && !seen.has(entryLower)) {
      seen.add(entryLower);
      matches.push(entry);
    }
  }

  return matches;
}
