// Feuilles de style importées pour leur effet (Vite les extrait en fichier).
declare module "*.css" {}

// Texte brut d'un fichier (tests des jetons de thème, ENF-THM-001).
declare module "*?raw" {
  const text: string;
  export default text;
}
