import { split } from "impasto";
import { Input, type InputProps } from "./input";
import { SearchIcon } from "./internal/icons";
import { CONTROL_SIZES, resolveControlSize, useGlisseTheme } from "./internal/tokens";

export type SearchFieldProps = InputProps;

/** A capsule `Input` for searching: magnifier glyph, `"Search"` placeholder, and clear button. */
export function SearchField(props: SearchFieldProps) {
  const [own, rest] = split(props, [
    "icon",
    "placeholder",
    "clearable",
    "returnKeyType",
    "role",
    "borderRadius",
    "size",
  ]);
  const { tokens } = useGlisseTheme();
  const sz = () => resolveControlSize(own.size, "lg");

  return (
    <Input
      role={own.role ?? "searchbox"}
      size={own.size}
      borderRadius={own.borderRadius ?? CONTROL_SIZES[sz()].height * 0.5}
      placeholder={own.placeholder ?? "Search"}
      clearable={own.clearable ?? true}
      returnKeyType={own.returnKeyType ?? "search"}
      icon={own.icon ?? <SearchIcon size={15} color={tokens().placeholder} />}
      {...rest}
    />
  );
}
