/** Opens an order or deposit account in its own list. */
export function OrderLink({
  id,
  open,
}: {
  id: string;
  open: (id: string) => void;
}) {
  return (
    <button className="link" onClick={() => open(id)}>
      {id}
    </button>
  );
}
