import { useState, type ComponentProps } from "react";
import type { WikiPageDetail } from "../../api";
import { openDetailWindow } from "../../components/DetailWindowActions";
import { useNav } from "../../state/nav";
import { NewPageDialog } from "./NewPageDialog";
import { PageEditor } from "./PageEditor";
import { PageView } from "./PageView";

export function WikiWindow({ pageId, anchor }: { pageId: string; anchor?: string }) {
  const { navigate } = useNav();
  const [page, setPage] = useState<WikiPageDetail | null>(null);
  const [editing, setEditing] = useState<ComponentProps<typeof PageEditor>["target"] | null>(null);
  const [creating, setCreating] = useState(false);

  if (editing) {
    return <PageEditor
      target={editing}
      onClose={() => setEditing(null)}
      onSaved={(id) => {
        setEditing(null);
        if (editing.kind === "new") void openDetailWindow({ kind: "wiki", id })();
      }}
    />;
  }
  return (
    <>
      <PageView
        pageId={pageId}
        anchor={anchor}
        onOpen={(id) => navigate({ page: "wiki", wikiPage: id })}
        onLoaded={setPage}
        onEdit={() => setEditing({ kind: "edit", pageId })}
        onNewChild={() => setCreating(true)}
      />
      {creating && page && (
        <NewPageDialog
          space={page.spaceKey}
          parent={page.id}
          onClose={() => setCreating(false)}
          onStart={(request) => {
            setCreating(false);
            setEditing({ kind: "new", request });
          }}
        />
      )}
    </>
  );
}
