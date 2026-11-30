import type { LucideIcon } from 'lucide-react';
import {
  Activity,
  Box,
  Boxes,
  CalendarClock,
  Clock,
  Cog,
  Container,
  Cpu,
  Database,
  DatabaseZap,
  FileText,
  GitBranch,
  HardDrive,
  Network,
  Plug,
  Settings,
  ScrollText,
  Workflow,
  Wrench,
} from 'lucide-react';

const icons: Record<string, LucideIcon> = {
  activity: Activity,
  box: Box,
  boxes: Boxes,
  clock: Clock,
  cpu: Cpu,
  database: Database,
  'file-text': FileText,
  'git-branch': GitBranch,
  'hard-drive': HardDrive,
  network: Network,
  plug: Plug,
  redis: DatabaseZap,
  settings: Settings,
  wrench: Wrench,
  'calendar-clock': CalendarClock,
  cog: Cog,
  container: Container,
  'database-zap': DatabaseZap,
  'scroll-text': ScrollText,
  workflow: Workflow,
};

// One recognizable monochrome symbol per built-in plugin. All UI surfaces
// use the same resolver, including menus and detached/split workspace tabs.
const builtinIcons = new Map<string, LucideIcon>([
  ['cron-scheduler', CalendarClock],
  ['database-inspector', Database],
  ['disk-usage', HardDrive],
  ['docker-containers', Container],
  ['git-workspace', GitBranch],
  ['kubernetes-pods', Boxes],
  ['network-inspector', Network],
  ['process-explorer', Cpu],
  ['redis-inspector', DatabaseZap],
  ['server-performance', Activity],
  ['system-logs', ScrollText],
  ['systemd-services', Cog],
]);

interface PluginIconProps {
  name?: string;
  pluginId?: string;
  className?: string;
}

export function resolvePluginIcon(pluginId?: string, name?: string): LucideIcon {
  const builtin = pluginId ? builtinIcons.get(pluginId) : undefined;
  // Imported manifests can contain arbitrary identifier strings. Never
  // resolve inherited object members (e.g. "constructor") as components.
  return builtin ?? (name && Object.prototype.hasOwnProperty.call(icons, name) ? icons[name] : Plug);
}

export function PluginIcon({ name, pluginId, className }: PluginIconProps) {
  const Icon = resolvePluginIcon(pluginId, name);
  return <Icon className={className} aria-hidden="true" data-plugin-icon={pluginId ?? name ?? 'plug'} />;
}
