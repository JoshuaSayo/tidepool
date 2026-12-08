import { Favorite } from "@mui/icons-material";
import { Box, Link, Typography } from "@mui/material";

import { ModuleTitle } from "../TidalModule/Title";

// Tidepool is a native Rust port of open-source projects. This panel credits
// them and points to their authors, instead of upstream's donation details.
export default function DonatePanel() {
  return (
    <>
      <ModuleTitle
        title={
          <Box sx={{ display: "flex", gap: 1, alignItems: "center" }}>
            Credits
            <Favorite color="error" />
          </Box>
        }
      />
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Typography variant="body1">
          Tidepool is an unofficial, Docker-free Rust port built on the work of
          these open-source projects. If it is useful to you, please support
          their authors.
        </Typography>
        <ul>
          <li>
            <Link href="https://github.com/cstaelen/tidarr" target="_blank">
              Tidarr
            </Link>{" "}
            by cstaelen (MIT): the web interface and download workflow.
          </li>
          <li>
            <Link href="https://github.com/oskvr37/tiddl" target="_blank">
              tiddl
            </Link>{" "}
            by oskvr37 (Apache-2.0): the Tidal download logic ported to Rust.
          </li>
        </ul>
        <Typography variant="body1">
          And do not forget to support your local artists.
        </Typography>
      </Box>
    </>
  );
}
