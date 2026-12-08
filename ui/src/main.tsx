import ReactDOM from "react-dom/client";
import { BrowserRouter, Outlet, Route, Routes } from "react-router-dom";
import { ThemeProvider } from "@emotion/react";
import { CssBaseline } from "@mui/material";

import { BASE_PATH } from "./contants";
import MainLayout from "./components/MainLayout";
import { FloatingPlayer } from "./components/Player/FloatingPlayer";
import PrivateRoute, { ROUTE_LOGIN } from "./components/Security/PrivateRoute";
import Home from "./pages/Home";
import Login from "./pages/Login";
import PageAlbum from "./pages/PageAlbum";
import PageArtist from "./pages/PageArtist";
import PageMix from "./pages/PageMix";
import PagePlaylist from "./pages/PagePlaylist";
import PageTrack from "./pages/PageTrack";
import { Parameters } from "./pages/Parameters";
import PageProcessing from "./pages/Processing";
import Search from "./pages/Search";
import { APIFetcherProvider } from "./provider/ApiFetcherProvider";
import { AuthProvider } from "./provider/AuthProvider";
import { ConfigProvider } from "./provider/ConfigProvider";
import { PlayerProvider } from "./provider/PlayerProvider";

import { tidepoolTheme as darkTheme } from "./tidepool/theme";

import "./index.css";
import "./tidepool/tidepool.css";
import { isAndroidApp } from "./tidepool/android";
import { PhoneSettings } from "./tidepool/PhoneShell";

function DefaultLayout() {
  return (
    <MainLayout>
      <Outlet />
    </MainLayout>
  );
}

const root = ReactDOM.createRoot(
  document.getElementById("root") as HTMLElement,
);

root.render(
  <ThemeProvider theme={darkTheme}>
    <CssBaseline />
    <BrowserRouter basename={BASE_PATH}>
      <APIFetcherProvider>
        <ConfigProvider>
          <AuthProvider>
            <PlayerProvider>
              <FloatingPlayer />
              <Routes>
                <Route path={ROUTE_LOGIN} element={<Login />} />
                <Route element={<PrivateRoute />}>
                  <Route element={<DefaultLayout />}>
                    <Route path="/" element={<Home />} />
                    <Route path="/search/:keywords" element={<Search />} />
                    <Route path="/artist/:id" element={<PageArtist />} />
                    <Route path="/mix/:id" element={<PageMix />} />
                    <Route path="/playlist/:id" element={<PagePlaylist />} />
                    <Route path="/album/:id" element={<PageAlbum />} />
                    <Route path="/track/:id" element={<PageTrack />} />
                    <Route path="/processing" element={<PageProcessing />} />
                    <Route path="/parameters" element={isAndroidApp() ? <PhoneSettings /> : <Parameters />} />
                  </Route>
                </Route>
              </Routes>
            </PlayerProvider>
          </AuthProvider>
        </ConfigProvider>
      </APIFetcherProvider>
    </BrowserRouter>
  </ThemeProvider>,
);
