import { lazy, Suspense, type ComponentProps } from "react";
import { Skeleton } from "../../../components/common";

const Editor = lazy(() => import("./NoteEditor").then(({ NoteEditor }) => ({ default: NoteEditor })));

export function NoteEditor(props: ComponentProps<typeof Editor>) {
  return (
    <Suspense
      fallback={
        <div className={props.compact ? "note-editor-skeleton compact" : "note-editor-skeleton"}>
          <Skeleton lines={props.compact ? 3 : 5} />
        </div>
      }
    >
      <Editor {...props} />
    </Suspense>
  );
}
