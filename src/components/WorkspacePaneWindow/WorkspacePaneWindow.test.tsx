import { useState } from 'react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Mosaic, type MosaicNode } from 'react-mosaic-component2';
import { WorkspacePaneWindow } from './WorkspacePaneWindow';
import { PaneDropZone } from '../PaneDropZone';
import { dockPane } from '../../lib/docking';
import { getLeaves } from '../../lib/mosaicTree';

const initial: MosaicNode<string> = {
  direction: 'column', first: 'terminal', splitPercentage: 37,
  second: { direction: 'row', first: 'plugin', second: 'file', splitPercentage: 64 },
};

describe('workspace pane gestures with the real Mosaic renderer', () => {
  let tree: MosaicNode<string> | null;
  let hit: Element | null;
  let change = vi.fn<(value: MosaicNode<string> | null) => void>();
  const close = vi.fn();
  function Harness() {
    const [value, setValue] = useState<MosaicNode<string> | null>(initial);
    tree = value;
    return <Mosaic<string> value={value} onChange={change} renderTile={(id, path) => (
      <WorkspacePaneWindow paneId={id} path={path} title={id}
        toolbarControls={<button onClick={close}>close {id}</button>}
        onPaneDrop={(target, _direction, side) => setValue(current => dockPane(current, target, id, side!))}>
        <PaneDropZone paneId={id}>{id} content</PaneDropZone>
      </WorkspacePaneWindow>
    )} />;
  }
  beforeEach(() => {
    tree = initial; hit = null; change = vi.fn(); close.mockClear();
    Object.defineProperty(document, 'elementFromPoint', { configurable: true, value: () => hit });
    window.innerWidth = 1200; window.innerHeight = 800;
    render(<Harness />);
    document.querySelectorAll<HTMLElement>('[data-pane-id]').forEach(pane => {
      pane.getBoundingClientRect = () => ({ left: 300, top: 200, width: 600, height: 400 } as DOMRect);
    });
  });
  afterEach(() => { window.dispatchEvent(new Event('blur')); cleanup(); vi.restoreAllMocks(); });
  const begin = () => {
    fireEvent.mouseDown(screen.getByText('terminal', { selector: 'span' }), { button: 0, clientX: 400, clientY: 150 });
    hit = document.querySelector('[data-pane-id="plugin"]');
    fireEvent.mouseMove(document, { buttons: 1, clientX: 310, clientY: 350 });
  };
  it('keeps every pane and split ratio unchanged until release, then moves exactly one pane', () => {
    begin();
    expect(tree).toBe(initial);
    expect(change).not.toHaveBeenCalled();
    expect(document.querySelectorAll('.mosaic-preview')).toHaveLength(0);
    expect(hit).toHaveAttribute('data-dock-side', 'left');
    fireEvent.mouseUp(document, { clientX: 310, clientY: 350 });
    expect(getLeaves(tree)).toEqual(['terminal', 'plugin', 'file']);
    expect(tree).toEqual({ direction: 'row', splitPercentage: 64,
      first: { direction: 'row', first: 'terminal', second: 'plugin', splitPercentage: 50 }, second: 'file' });
    expect(document.querySelector('[data-dock-side]')).toBeNull();
    expect(document.body).not.toHaveClass('tab-dragging');
  });
  it.each(['escape', 'blur', 'outside'])('cancels %s without saving a collapsed or reset layout', reason => {
    begin();
    if (reason === 'escape') fireEvent.keyDown(document, { key: 'Escape' });
    if (reason === 'blur') fireEvent.blur(window);
    if (reason === 'outside') fireEvent.mouseLeave(document, { buttons: 1 });
    fireEvent.mouseUp(document, { clientX: 310, clientY: 350 });
    expect(tree).toBe(initial);
    expect(change).not.toHaveBeenCalled();
    expect(document.querySelector('[data-dock-side]')).toBeNull();
  });
  it('does not duplicate or preview a drop onto itself', () => {
    begin(); hit = document.querySelector('[data-pane-id="terminal"]');
    fireEvent.mouseMove(document, { buttons: 1, clientX: 310, clientY: 350 });
    expect(document.querySelector('[data-dock-side]')).toBeNull();
    fireEvent.mouseUp(document, { clientX: 310, clientY: 350 });
    expect(tree).toBe(initial);
  });
  it('keeps titlebar controls clickable and does not arm a drag from a button', () => {
    fireEvent.mouseDown(screen.getByText('close terminal'), { button: 0, clientX: 400, clientY: 150 });
    hit = document.querySelector('[data-pane-id="plugin"]');
    fireEvent.mouseMove(document, { buttons: 1, clientX: 310, clientY: 350 });
    fireEvent.mouseUp(document, { clientX: 310, clientY: 350 });
    fireEvent.click(screen.getByText('close terminal'));
    expect(close).toHaveBeenCalledTimes(1);
    expect(tree).toBe(initial);
  });
  it('accepts a drop on the target toolbar using the pane bounds, not a duplicate target', () => {
    begin(); hit = screen.getByText('plugin', { selector: 'span' });
    fireEvent.mouseUp(document, { clientX: 310, clientY: 350 });
    expect(tree).not.toBe(initial);
    expect(getLeaves(tree)).toHaveLength(3);
    expect(document.querySelectorAll('[data-pane-id]')).toHaveLength(3);
  });

  it.each(['touch', 'pen'])('keeps %s dragging without invoking the HTML5 layout-collapse path', pointerType => {
    const pointer = (target: Element | Document, type: string, x: number, y: number) => {
      const event = new MouseEvent(type, { bubbles: true, cancelable: true, button: 0,
        buttons: type === 'pointerup' ? 0 : 1, clientX: x, clientY: y });
      Object.defineProperties(event, { pointerId: { value: 7 }, pointerType: { value: pointerType } });
      fireEvent(target, event);
    };
    pointer(screen.getByText('terminal', { selector: 'span' }), 'pointerdown', 400, 150);
    hit = document.querySelector('[data-pane-id="plugin"]');
    pointer(document, 'pointermove', 310, 350);
    expect(tree).toBe(initial);
    pointer(document, 'pointerup', 310, 350);
    expect(tree).not.toBe(initial);
    expect(getLeaves(tree)).toHaveLength(3);
    expect(change).not.toHaveBeenCalled();
  });

  it('cancels cleanly when its source is unmounted before release', () => {
    begin(); cleanup();
    fireEvent.mouseUp(document, { clientX: 310, clientY: 350 });
    expect(change).not.toHaveBeenCalled();
    expect(document.body).not.toHaveClass('tab-dragging');
  });
});
