/**
 * The error boundary every node of a view is drawn inside.
 *
 * A view is untrusted input and a component is code, so the renderer assumes one can make
 * the other throw. When a node does, that node draws the placeholder and its siblings, its
 * parent and the frame are untouched: a bad block costs the person that block.
 *
 * The boundary is keyed by the node's id (`render-view.tsx`), so a different node never
 * inherits a failure, and it tries again when `attempt` changes, which the renderer moves
 * when the view's data is answered again: a block that failed on one answer is not stuck
 * failed on the next.
 */
import { Component, type ReactNode } from "react";
import { Placeholder } from "./placeholder.js";

interface NodeBoundaryProps {
  /** Changes when there is new data to try with. */
  attempt: unknown;
  children: ReactNode;
}

interface NodeBoundaryState {
  failed: boolean;
  attempt: unknown;
}

export class NodeBoundary extends Component<NodeBoundaryProps, NodeBoundaryState> {
  override state: NodeBoundaryState = { failed: false, attempt: this.props.attempt };

  static getDerivedStateFromError(): Partial<NodeBoundaryState> {
    return { failed: true };
  }

  static getDerivedStateFromProps(props: NodeBoundaryProps, state: NodeBoundaryState): NodeBoundaryState | null {
    return props.attempt === state.attempt ? null : { failed: false, attempt: props.attempt };
  }

  override render(): ReactNode {
    return this.state.failed ? <Placeholder reason="failed" /> : this.props.children;
  }
}
