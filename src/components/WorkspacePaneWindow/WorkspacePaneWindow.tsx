import type { ReactNode } from 'react';
import { MosaicWindow, type MosaicWindowProps } from 'react-mosaic-component2';
import { beginPaneDragOnMouseDown, beginPaneDragOnPointerDown, type PaneDragStart } from '../../lib/tabDragController';

interface WorkspacePaneWindowProps extends Omit<MosaicWindowProps<string>, 'draggable' | 'renderToolbar' | 'renderPreview'> {
  paneId: string;
  icon?: ReactNode;
  onPaneDrop: PaneDragStart['onPaneDrop'];
}

/** All pane types share one gesture and one preview. Never let HTML5 DnD
 * create a second window image or collapse the source's live layout. */
export function WorkspacePaneWindow({ paneId, icon, onPaneDrop, ...props }: WorkspacePaneWindowProps) {
  return (
    <MosaicWindow<string>
      {...props}
      draggable={false}
      renderPreview={() => <span hidden aria-hidden="true" />}
      renderToolbar={({ title, toolbarControls }) => (
        <div
          className="workspace-pane-toolbar flex h-full min-w-0 flex-1 items-center"
          onMouseDown={(event) => beginPaneDragOnMouseDown(event, { paneId, onPaneDrop })}
          onPointerDown={(event) => beginPaneDragOnPointerDown(event, { paneId, onPaneDrop })}
          onDragStart={(event) => event.preventDefault()}
        >
          <div className="mosaic-window-title" title={title}>
            {icon}
            <span className="min-w-0 truncate">{title}</span>
          </div>
          <div className="mosaic-window-controls" onMouseDown={(event) => event.stopPropagation()}>
            {toolbarControls}
          </div>
        </div>
      )}
    />
  );
}
