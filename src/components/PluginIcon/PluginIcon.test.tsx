import { render, screen } from '@testing-library/react';
import { Plug, Wrench } from 'lucide-react';
import { describe, expect, it } from 'vitest';
import { PluginIcon, resolvePluginIcon } from './PluginIcon';
import type { PluginManifest } from '../../plugins/types';

const manifests = Object.values(import.meta.glob<PluginManifest>(
  '../../../plugins/builtin/*/plugin.json',
  { eager: true, import: 'default' },
));

describe('plugin identity icons', () => {
  it('gives every built-in manifest a distinct non-fallback glyph', () => {
    expect(manifests.length).toBeGreaterThan(0);
    const glyphs = manifests.map(manifest => resolvePluginIcon(manifest.id, manifest.icon));
    expect(glyphs).not.toContain(Plug);
    expect(new Set(glyphs).size).toBe(manifests.length);
  });

  it('keeps the manifest icon and safe default for imported plugins', () => {
    expect(resolvePluginIcon('custom-tools', 'wrench')).toBe(Wrench);
    for (const name of ['missing-icon', 'constructor', '__proto__', 'toString']) {
      expect(resolvePluginIcon('custom-tools', name)).toBe(Plug);
    }
  });

  it('uses the plugin id even before its catalog record has loaded', () => {
    const { container } = render(<div role="tab" aria-label="Docker"><PluginIcon pluginId="docker-containers" /></div>);
    expect(screen.getByRole('tab', { name: 'Docker' })).toBeInTheDocument();
    const glyph = container.querySelector('svg[data-plugin-icon="docker-containers"]');
    expect(glyph).toHaveAttribute('aria-hidden', 'true');
    expect(glyph).toHaveClass('lucide-container');
  });
});
