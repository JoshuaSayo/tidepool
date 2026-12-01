import { useEffect, useState } from "react";
import styled from "@emotion/styled";
import { Cancel, Replay, Terminal } from "@mui/icons-material";
import TerminalIcon from "@mui/icons-material/Terminal";
import { Box, Button, Dialog, DialogActions, DialogTitle } from "@mui/material";
import { useProcessingProvider } from "src/provider/ProcessingProvider";
import { ConsoleLog } from "src/tidepool/ConsoleLog";
import { ProcessingItemType } from "src/types";

import { useItemOutput } from "../../hooks/useItemOutput";

export const DialogTerminal = ({ item }: { item: ProcessingItemType }) => {
  const [openOutput, setOpenOutput] = useState(false);
  const { output, connect, disconnect } = useItemOutput(
    openOutput ? item.id.toString() : null,
  );
  const { actions } = useProcessingProvider();

  async function retry() {
    await actions.retryItem(item);
  }

  async function retryPostProcessing() {
    await actions.retryPostProcessing(item.id);
  }

  // Connect to SSE when dialog opens, disconnect when closes
  useEffect(() => {
    if (openOutput) {
      connect();
    } else {
      disconnect();
    }
  }, [openOutput, connect, disconnect]);

  const isProcessing = ["processing", "download", "queue_processing"].includes(
    item.status,
  );

  return (
    <div>
      <TerminalButton
        onClick={() => setOpenOutput(true)}
        data-testid="btn-console"
      >
        <TerminalIcon />
      </TerminalButton>
      <Dialog
        open={openOutput}
        onClose={() => setOpenOutput(false)}
        aria-labelledby="alert-dialog-title"
        aria-describedby="alert-dialog-description"
        style={{ zIndex: 9999 }}
        maxWidth="md"
        fullWidth
        slotProps={{ paper: { sx: { height: "min(80vh, 760px)" } } }}
      >
        <DialogTitle id="alert-dialog-title">
          <Box
            sx={{
              gap: 1,
              alignItems: "center",
              display: "flex",
            }}
          >
            <Terminal color="primary" />
            Console output
          </Box>
        </DialogTitle>
        <ConsoleLog output={output} />
        <DialogActions>
          <Box
            sx={{
              flex: "1 1 0",
              gap: 1,
              display: "flex",
              flexWrap: "wrap",
            }}
          >
            <Button
              size="small"
              variant="outlined"
              color="error"
              startIcon={<Cancel />}
              onClick={() => {
                setOpenOutput(false);
                actions.removeItem(item.id);
              }}
            >
              {isProcessing ? "Cancel" : "Remove"}
            </Button>
            {item.status === "error" && (
              <>
                <Button
                  size="small"
                  startIcon={<Replay />}
                  variant="outlined"
                  onClick={() => retry()}
                >
                  Retry download
                </Button>
                <Button
                  size="small"
                  startIcon={<Replay />}
                  variant="outlined"
                  data-testid="btn-dialog-retry-post-processing"
                  onClick={() => retryPostProcessing()}
                >
                  Retry post processing
                </Button>
              </>
            )}
          </Box>
          <Button
            size="small"
            variant="outlined"
            onClick={() => setOpenOutput(false)}
          >
            Close
          </Button>
        </DialogActions>
      </Dialog>
    </div>
  );
};

const TerminalButton = styled(Button)`
  min-width: 0;
  padding: 0;
`;
