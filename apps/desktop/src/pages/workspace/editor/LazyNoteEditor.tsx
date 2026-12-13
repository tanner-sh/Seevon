import { lazy, Suspense, type ComponentProps } from "react";
import { Skeleton } from "../../../components/common";

const Editor = lazy(() => import("./NoteEditor").then(({ NoteEditor }) => ({ default: NoteEditor })));

export function NoteEditor(props: ComponentProps<typeof Editor>) {
  return (
    <Suspense fallback={<Skeleton lines={4} />}>
      <Editor {...props} />
    </Suspense>
  );
}
