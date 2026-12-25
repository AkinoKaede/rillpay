import { Choice } from "@/components/menu";
import { listStatus } from "./list-status";

const any = "Any Status";

export function StatusFilter({
  page,
  status,
  onChange,
}: {
  page: string;
  status?: string;
  onChange: (status?: string) => void;
}) {
  const labels = listStatus[page];
  return (
    <Choice
      label="Status"
      value={status ? labels[status] : any}
      options={[any, ...Object.values(labels)]}
      onChange={(label) =>
        onChange(Object.keys(labels).find((key) => labels[key] === label))
      }
    />
  );
}
